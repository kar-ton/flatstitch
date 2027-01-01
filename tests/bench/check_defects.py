#!/usr/bin/env python3
"""Дефекти К-1...К-5, Ш-7, Я-1, Я-3 і порожнє перекриття готовою програмою. Код виходу 1, якщо є FAIL.

    cargo build --release -p flatstitch-cli
    python tests/bench/check_defects.py              # усі
    python tests/bench/check_defects.py K2 K4        # лише вказані

Коди латиницею: K1 = К-1, S7 = Ш-7, Q1 = Я-1, Q3 = Я-3, P9 = П-9.
На 2.0.0-alpha.1 (e9d7e75) усі перевірки мають падати; P9 додано пізніше, там її не запускали.
"""
import hashlib
import os
import subprocess
import sys
import tempfile
import time
import warnings
from pathlib import Path

import cv2
import numpy as np
import tifffile

ROOT = Path(__file__).resolve().parents[2]
SETS = ROOT / "target" / "bench-sets"
FIX = ROOT / "tests" / "fixtures" / "grid4_rgb8"
BIN = Path(os.environ.get("FLATSTITCH_BIN", ROOT / "target" / "release" / "flatstitch"))


def run(*args):
    return subprocess.run([str(BIN), "--lang", "en", *map(str, args)],
                          capture_output=True, text=True)


def tiles():
    files = sorted(FIX.glob("*.png"))
    if len(files) != 4:
        sys.exit("Немає tests/fixtures: запустіть python tests/tools/gen_fixtures.py")
    return [cv2.imread(str(f)) for f in files]


def write(d, images):
    d.mkdir()
    for k, im in enumerate(images):
        cv2.imwrite(str(d / f"tile_{k:02d}.png"), im)
    return d


def rgb8(path):
    a = tifffile.imread(path)
    if a.dtype == np.uint16:
        a = (a / 257.0).round().astype(np.uint8)
    if a.ndim == 2 or a.shape[2] <= 2:  # сірий, можливо з альфою
        g = a if a.ndim == 2 else a[..., 0]
        return np.dstack([g] * 3)
    return a[..., :3]


def k1(t):
    out = t / "o.tiff"
    r = run(SETS / "unrelated", "-o", out)
    parts = [p for p in t.glob("o*.tiff")]
    return len(parts) == 3, f"3 незвʼязані креслення -> файлів {len(parts)}, код {r.returncode}"


def k2(t):
    src = tiles()
    gray = lambda im: cv2.cvtColor(im, cv2.COLOR_BGR2GRAY)
    wide = lambda im: im.astype(np.uint16) * 257
    rgba = lambda im: cv2.cvtColor(im, cv2.COLOR_BGR2BGRA)
    run(write(t / "ref", src), "-o", t / "ref.tiff")
    ref = cv2.cvtColor(rgb8(t / "ref.tiff"), cv2.COLOR_RGB2GRAY).astype(float)
    bad = []
    for label, fn in (("сірий", gray), ("16 біт", wide), ("RGBA", rgba),
                      ("сірий 16 біт", lambda im: wide(gray(im)))):
        for pos in (0, 1):
            name = f"{len(bad)}_{label}_{pos}".replace(" ", "_")
            d = write(t / name, [fn(im) if k == pos else im for k, im in enumerate(src)])
            out = t / f"{name}.tiff"
            r = run(d, "-o", out)
            what = f"{label} на місці {pos + 1}"
            if r.returncode or not out.exists():
                bad.append(f"{what}: код {r.returncode}")
                continue
            got = cv2.cvtColor(rgb8(out), cv2.COLOR_RGB2GRAY).astype(float)
            h, w = min(got.shape[0], ref.shape[0]), min(got.shape[1], ref.shape[1])
            diff = np.abs(got[:h, :w] - ref[:h, :w]).mean()
            if diff > 2.0:
                bad.append(f"{what}: середня різниця {diff:.0f} рівнів")
    return not bad, "; ".join(bad) or "8 поєднань форматів правильні"


def k3(t):
    out = t / "o.tiff"
    run(SETS / "seam", "-o", out)
    o = rgb8(out).astype(float).mean(2)
    b = cv2.imread(str(SETS / "seam_base" / "base.png")).astype(float).mean(2)
    worst, at = 0.0, None
    # Зона шва x = 500...800; 50 px від кутів перекриття не рахуємо (П-3).
    for y in range(50, 620, 30):
        ref, got = b[y:y + 30, 450:850], o[y:y + 30, 450:850]
        # Лише папір: на чорних лініях затемнення на 20 рівнів обрізається до 0.
        paper = np.where(ref > 100, ref - got, np.nan)
        paper[:, (ref > 100).sum(axis=0) < 10] = np.nan
        with warnings.catch_warnings():
            warnings.simplefilter("ignore")  # стовпці без паперу дають NaN
            step = np.nan_to_num(np.abs(np.diff(np.nanmedian(paper, axis=0))))
        if step.max() > worst:
            worst, at = step.max(), (450 + int(step.argmax()), y)
    return worst <= 3.0, f"найбільший стрибок {worst:.1f} рівня (до 3) біля x, y = {at}"


def k4(t):
    d = write(t / "scans", tiles())
    r1, r2 = run(d), run(d)
    outs = sorted(d.glob("*.tif*"), key=lambda p: p.stat().st_mtime)
    if r1.returncode or r2.returncode or len(outs) != 2:
        return False, f"коди {r1.returncode}, {r2.returncode}, файлів {len(outs)}"
    a, b = (tifffile.imread(p) for p in outs)
    same = a.shape == b.shape and np.array_equal(a, b)
    return same, "другий запуск дав той самий результат" if same else \
        f"другий запуск дав інший результат: {a.shape} -> {b.shape}"


def k5(t):
    d = write(t / "scans", tiles())
    victim = d / "tile_01.png"
    other = t / "existing.tiff"
    other.write_bytes(b"keep me")
    before = hashlib.md5(victim.read_bytes()).hexdigest()
    r1 = run(d, "-o", victim)
    safe = hashlib.md5(victim.read_bytes()).hexdigest() == before
    if not safe:  # відновити вхід, щоб друга перевірка була чесною
        cv2.imwrite(str(victim), tiles()[1])
    r2 = run(d, "-o", other)
    kept = other.read_bytes() == b"keep me"
    return safe and kept and r1.returncode != 0 and r2.returncode != 0, \
        f"вхідний скан {'цілий' if safe else 'ЗНИЩЕНО'}, наявний файл " \
        f"{'цілий' if kept else 'ПЕРЕЗАПИСАНО'}, коди {r1.returncode} і {r2.returncode}"


def s7(t):
    if not hasattr(os, "wait4"):
        return True, "пропущено: лише Linux"
    if (os.cpu_count() or 1) < 2:
        return True, "пропущено: одне ядро"
    start = time.monotonic()
    p = subprocess.Popen([str(BIN), "--jobs", "1", str(SETS / "s4"), "-o", str(t / "o.tiff")],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    _, _, ru = os.wait4(p.pid, 0)
    load = (ru.ru_utime + ru.ru_stime) / (time.monotonic() - start)
    return load <= 1.05, f"--jobs 1 займає {load:.2f} ядра (до 1.05)"


def q1(t):
    d = t / "dpi"
    d.mkdir()
    for k, im in enumerate(tiles()):
        tifffile.imwrite(d / f"tile_{k:02d}.tif", im[..., ::-1], photometric="rgb",
                         resolution=(600, 600), resolutionunit="INCH")
    run(d, "-o", t / "o.tiff")
    with tifffile.TiffFile(t / "o.tiff") as f:
        tags = f.pages[0].tags
        got = [tags[c].value if c in tags else None for c in (282, 283, 296)]
    ok = None not in got and got[0][0] / got[0][1] == 600 and got[1][0] / got[1][1] == 600 \
        and int(got[2]) == 2
    return ok, f"вхід 600 dpi, теги 282/283/296 на виході: {got}"


def q3(t):
    bad = []
    for v in ("0", "-1", "nan"):
        r = run(FIX, f"--downscale={v}", "-o", t / "o.tiff")
        if r.returncode != 2:
            bad.append(f"{v}: код {r.returncode} замість 2")
    return not bad, "; ".join(bad) or "недопустимі значення відхилено"


def p9(t):
    """Порожнє перекриття: пояснення й код 1, а не склеєний навмання файл."""
    r = run(SETS / "blank", "-o", t / "o.tiff")
    files = [f.name for f in t.iterdir()]
    ok = r.returncode == 1 and not files and "overlap" in r.stderr
    return ok, f"порожнє перекриття: код {r.returncode}, файли {files}, {r.stderr.strip()[-90:]!r}"


CHECKS = {"K1": k1, "K2": k2, "K3": k3, "K4": k4, "K5": k5, "S7": s7, "Q1": q1, "Q3": q3,
          "P9": p9}
NEEDS = {"K1": "unrelated", "K3": "seam", "S7": "s4", "P9": "blank"}

if __name__ == "__main__":
    names = sys.argv[1:] or list(CHECKS)
    unknown = [n for n in names if n not in CHECKS]
    if unknown:
        sys.exit(f"Невідомі коди: {unknown}. Доступні: {', '.join(CHECKS)}")
    failed = False
    for n in names:
        if n in NEEDS and not (SETS / NEEDS[n]).exists():
            sys.exit(f"Немає набору: python tests/bench/gen_sets.py {NEEDS[n]}")
        with tempfile.TemporaryDirectory() as tmp:
            try:
                ok, msg = CHECKS[n](Path(tmp))
            except Exception as e:  # зіпсований або відсутній вихідний файл теж дефект
                ok, msg = False, f"{type(e).__name__}: {e}"
        failed |= not ok
        print(f"{'ok  ' if ok else 'FAIL'} {n}: {msg}", flush=True)
    sys.exit(1 if failed else 0)
