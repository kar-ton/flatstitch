#!/usr/bin/env python3
"""Час і памʼять програми на наборах ТЗ 2.1 (лише Linux). Код виходу 1 за перевищення порогу.

    python tests/bench/run_bench.py                      # усі набори, медіана 3 запусків
    python tests/bench/run_bench.py s4 --runs 1
    python tests/bench/run_bench.py s4 -- --downscale 2 --max-features 2000

Пороги часу задано для 2 ядер Xeon 2,3 ГГц. На іншому ПК дивіться на
співвідношення з попереднім комітом: --no-limits прибирає перевірку порогів.
Процес, що перевищив --mem-limit ГБ, зупиняється, щоб не завис компʼютер.
"""
import argparse
import os
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SETS = ROOT / "target" / "bench-sets"
BIN = Path(os.environ.get("FLATSTITCH_BIN", ROOT / "target" / "release" / "flatstitch"))
LIMITS = {"s4": (3.5, 1.3), "s12": (10, 1.5), "s30": (9, 0.8), "s600": (5, 1.8)}  # с, ГБ


def watch(p, limit_gb, state):
    while not state["done"]:
        try:
            for line in open(f"/proc/{p.pid}/status"):
                if line.startswith("VmRSS") and int(line.split()[1]) / 1e6 > limit_gb:
                    state["killed"] = True
                    p.kill()
                    return
        except OSError:
            return
        time.sleep(0.02)


def once(folder, extra, limit_gb, binary=BIN):
    with tempfile.TemporaryDirectory() as tmp:
        state = {"done": False, "killed": False}
        start = time.monotonic()
        p = subprocess.Popen([str(binary), str(folder), "-o", f"{tmp}/o.tiff", *extra],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        w = threading.Thread(target=watch, args=(p, limit_gb, state), daemon=True)
        w.start()
        _, status, ru = os.wait4(p.pid, 0)
        state["done"] = True
        wall = time.monotonic() - start
        w.join()
    # Лінукс рахує ru_maxrss у КіБ.
    return wall, ru.ru_maxrss * 1024 / 1e9, status, state["killed"]


if __name__ == "__main__":
    argv, extra = sys.argv[1:], []
    if "--" in argv:
        cut = argv.index("--")
        argv, extra = argv[:cut], argv[cut + 1:]
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("sets", nargs="*", default=[])
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--mem-limit", type=float, default=4.0)
    ap.add_argument("--no-limits", action="store_true")
    a = ap.parse_args(argv)
    failed = False
    for name in a.sets or list(LIMITS):
        if not (SETS / name).exists():
            sys.exit(f"Немає набору: python tests/bench/gen_sets.py {name}")
        res = []
        for _ in range(a.runs):
            res.append(once(SETS / name, extra, a.mem_limit))
            if res[-1][2]:
                break
        if res[-1][2]:
            failed = True
            why = f"понад {a.mem_limit} ГБ памʼяті" if res[-1][3] else f"статус {res[-1][2]}"
            print(f"FAIL {name}: зупинено, {why}", flush=True)
            continue
        wall, mem = statistics.median(r[0] for r in res), max(r[1] for r in res)
        lim = LIMITS.get(name)
        ok = a.no_limits or not lim or (wall <= lim[0] and mem <= lim[1])
        failed |= not ok
        note = "" if a.no_limits or not lim else f" (до {lim[0]} с, {lim[1]} ГБ)"
        print(f"{'ok  ' if ok else 'FAIL'} {name}: {wall:.1f} с, {mem:.2f} ГБ{note}", flush=True)
    sys.exit(1 if failed else 0)
