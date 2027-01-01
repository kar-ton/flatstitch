#!/usr/bin/env python3
"""Створює набори для ТЗ 2.1 у target/bench-sets (близько 1 ГБ, git їх не бачить).

    python tests/bench/gen_sets.py            # усі набори
    python tests/bench/gen_sets.py s4 seam    # лише вказані

Потрібне середовище з tests/tools/requirements.txt.
"""
import shutil
import sys
from pathlib import Path

import cv2
import numpy as np

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests" / "tools"))
import gen_fixtures as g  # noqa: E402

OUT = ROOT / "target" / "bench-sets"

# назва: колонки, рядки, ширина, висота тайла, перекриття, seed
GRIDS = {
    "s4": (2, 2, 2480, 3508, 0.20, 11),    # 4 x A4, 300 dpi
    "s12": (3, 4, 2480, 3508, 0.20, 12),   # 12 x A4, 300 dpi
    "s30": (5, 6, 1240, 1754, 0.25, 13),   # 30 x 2,2 Мп
    "s600": (2, 1, 4960, 7016, 0.20, 14),  # 2 x A4, 600 dpi
}


def fresh(name: str) -> Path:
    d = OUT / name
    shutil.rmtree(d, ignore_errors=True)
    d.mkdir(parents=True)
    return d


def grid(name: str) -> None:
    cols, rows, tw, th, ov, seed = GRIDS[name]
    bw = int(tw + (cols - 1) * tw * (1 - ov))
    bh = int(th + (rows - 1) * th * (1 - ov))
    rng = np.random.default_rng(seed)
    base = g.draw_base(bw, bh, seed)
    fresh(name)
    g.make_set(OUT, name, base, g.grid_layout(bw, bh, cols, rows, tw, th, rng, 1.0),
               (tw, th), ".png")


def noisy(name: str) -> None:
    """Те саме з розмиттям, шумом сенсора, різною яскравістю та JPEG."""
    src = OUT / name[:-1]
    if not (src / "truth.json").exists():
        grid(name[:-1])
    d = fresh(name)
    shutil.copy(src / "truth.json", d)
    seed = GRIDS[name[:-1]][5]
    rng = np.random.default_rng(seed)
    cv2.setRNGSeed(seed)
    for f in sorted(src.glob("*.png")):
        im = cv2.GaussianBlur(cv2.imread(str(f)), (0, 0), 0.7)
        n = np.zeros(im.shape, np.int16)
        cv2.randn(n, 0, 5)
        gain, bias = 1 + rng.uniform(-0.06, 0.06), rng.uniform(-8, 8)
        im = np.clip(im.astype(np.float32) * gain + bias + n, 0, 255).astype(np.uint8)
        cv2.imwrite(str(d / (f.stem + ".jpg")), im, [cv2.IMWRITE_JPEG_QUALITY, 88])


def unrelated() -> None:
    """Три різні креслення по 2 скани з однаковими написами: має вийти 3 файли."""
    d = fresh("unrelated")
    for k in range(3):
        rng = np.random.default_rng(50 + k)
        base = g.draw_base(4464, 3508, 60 + k, text=True)
        tmp = fresh(f"_tmp{k}")
        g.make_set(OUT, tmp.name, base, g.grid_layout(4464, 3508, 2, 1, 2480, 3508, rng, 1.0),
                   (2480, 3508), ".png")
        for f in sorted(tmp.glob("*.png")):
            f.rename(d / f"g{k}_{f.name}")
        shutil.rmtree(tmp)


def sparse(name: str, labels: list[str], frame: bool) -> None:
    """2 x A4, 300 dpi, у перекритті (20 %) майже або зовсім нічого немає.

    Шум у кожного скану свій, а смуга перекриття рівна: спільне для двох
    сканів зерно паперу підказало б зсув, чого на справжніх сканах немає.
    """
    seed, tw, th, overlap, tilt = 22, 2480, 3508, 496, 90
    rng = np.random.default_rng(seed)
    cv2.setRNGSeed(seed)
    bw = 2 * tw - overlap
    base = g.draw_base(bw, th, seed)
    # Запас tilt: нахил до 1 градуса зсуває край скану на 61 px.
    x0, x1 = tw - overlap - tilt, tw + tilt
    base[:, x0:x1] = 245
    if frame:
        for y in (150, th - 150):
            cv2.line(base, (x0, y), (x1, y), (40, 40, 40), 3, cv2.LINE_AA)
    for k, text in enumerate(labels):
        y = 250 + int((k + 0.5 + rng.uniform(-0.3, 0.3)) * (th - 500) / len(labels))
        x = tw - overlap + 120 + int(rng.integers(0, 80))
        cv2.putText(base, text, (x, y), cv2.FONT_HERSHEY_SIMPLEX, 1.1, (50, 50, 50), 2,
                    cv2.LINE_AA)

    def scan(t: np.ndarray) -> np.ndarray:
        n = np.zeros(t.shape, np.int16)
        cv2.randn(n, 0, 5)
        t = cv2.GaussianBlur(t, (0, 0), 0.7) * (1 + rng.uniform(-0.03, 0.03))
        return np.clip(t + rng.uniform(-4, 4) + n, 0, 255).astype(np.uint8)

    fresh(name)
    g.make_set(OUT, name, base, g.grid_layout(bw, th, 2, 1, tw, th, rng, 1.0), (tw, th),
               ".png", scan)


def seam() -> None:
    """Два тайли без нахилу, другий темніший на 20 рівнів; base.png — еталон."""
    d = fresh("seam")
    base = g.draw_base(1300, 700, 77)
    right, _ = g.cut_tile(base, (900, 350), (800, 700), 0.0)
    dark = np.clip(right.astype(int) - 20, 0, 255).astype(np.uint8)
    cv2.imwrite(str(d / "a.png"), base[:, :800, ::-1])
    cv2.imwrite(str(d / "b.png"), dark[..., ::-1])
    (OUT / "seam_base").mkdir(exist_ok=True)
    cv2.imwrite(str(OUT / "seam_base" / "base.png"), base[..., ::-1])


JOBS = {**{k: (lambda k=k: grid(k)) for k in GRIDS},
        **{k: (lambda k=k: noisy(k)) for k in ("s4n", "s12n", "s30n")},
        "unrelated": unrelated, "seam": seam,
        "sparse": lambda: sparse("sparse", ["R12.5", "A-A", "M8x1.25"], True),
        "blank": lambda: sparse("blank", [], False)}

if __name__ == "__main__":
    names = sys.argv[1:] or list(JOBS)
    unknown = [n for n in names if n not in JOBS]
    if unknown:
        sys.exit(f"Невідомі набори: {unknown}. Доступні: {', '.join(JOBS)}")
    OUT.mkdir(parents=True, exist_ok=True)
    for n in names:
        JOBS[n]()
