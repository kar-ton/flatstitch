#!/usr/bin/env python3
"""П-1: точність розкладки відносно truth.json. Код виходу 1, якщо поріг перевищено.

    cargo build --release -p flatstitch-core --example poses
    python tests/bench/check_accuracy.py s4 s12
    python tests/bench/check_accuracy.py s30 -- downscale=2 max_features=2000 min_inliers=40
"""
import json
import math
import subprocess
import sys
from pathlib import Path

import cv2
import numpy as np

ROOT = Path(__file__).resolve().parents[2]
SETS = ROOT / "target" / "bench-sets"
POSES = ROOT / "target" / "release" / "examples" / "poses"
MAX_ERROR_PX = 0.15   # П-1
FALSE_LINK_PX = 10.0  # звʼязок хибний, якщо кут тайла відхиляється більше
DEFAULT = ["s4", "s12", "s4n", "s12n", "s30", "s30n", "sparse"]


def mat(theta, x, y):
    c, s = math.cos(theta), math.sin(theta)
    return np.array([[c, -s, x], [s, c, y], [0, 0, 1.0]])


def check(name, options):
    folder = SETS / name
    truth = json.loads((folder / "truth.json").read_text())["tiles"]
    r = subprocess.run([str(POSES), str(folder), *options], capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL {name}: poses завершився з кодом {r.returncode}: {r.stderr[-300:]}")
        return False
    o = json.loads(r.stdout)
    h, w = cv2.imread(o["files"][0], cv2.IMREAD_UNCHANGED).shape[:2]
    corners = np.array([[0, 0, 1], [w, 0, 1], [w, h, 1], [0, h, 1.0]]).T
    # Порядок файлів у програмі й у truth.json збігається: обидва за назвою.
    g = [mat(math.radians(t["pose_in_base"]["theta_deg"]), t["pose_in_base"]["tx"],
             t["pose_in_base"]["ty"]) for t in truth]
    worst = 0.0
    for tiles in o["groups"]:
        a = np.hstack([(mat(*p[1:]) @ corners)[:2] for p in tiles]).T
        b = np.hstack([(g[p[0]] @ corners)[:2] for p in tiles]).T
        a, b = a - a.mean(0), b - b.mean(0)
        th = math.atan2((a[:, 0] * b[:, 1] - a[:, 1] * b[:, 0]).sum(), (a * b).sum())
        worst = max(worst, np.linalg.norm(a @ mat(th, 0, 0)[:2, :2].T - b, axis=1).max())
    false = 0
    for i, j, _, th, x, y in o["edges"]:
        d = (np.linalg.inv(g[j]) @ g[i] @ corners - mat(th, x, y) @ corners)[:2]
        false += np.abs(d).max() > FALSE_LINK_PX
    ok = len(o["groups"]) == 1 and false == 0 and worst <= MAX_ERROR_PX
    print(f"{'ok  ' if ok else 'FAIL'} {name}: похибка {worst:.3f} px (до {MAX_ERROR_PX}), "
          f"хибних звʼязків {false} з {len(o['edges'])}, груп {len(o['groups'])}, "
          f"реєстрація {o['seconds']:.1f} с", flush=True)
    return ok


if __name__ == "__main__":
    args = sys.argv[1:]
    cut = args.index("--") if "--" in args else len(args)
    results = [check(n, args[cut + 1:]) for n in (args[:cut] or DEFAULT)]
    sys.exit(0 if all(results) else 1)
