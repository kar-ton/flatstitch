#!/usr/bin/env python3
"""П-9: реальні набори сканів — час, памʼять, групи й залишкова похибка звʼязків (лише Linux).

    cargo build --release -p flatstitch-cli
    cargo build --release -p flatstitch-core --example poses
    python tests/bench/real_sets.py "план=~/скани/план/*.jpg" "аркуш=~/скани/аркуш"

Виводить десять найгірших звʼязків набору; з --all — усі.

Кожен набір — назва=тека або назва=маска. Скани лише читаються, результат
пишеться в тимчасову теку й видаляється. Скани в репозиторій не додавайте.

Похибка звʼязку — відстань між місцями, куди готова розкладка ставить ту
саму знайдену точку з двох сканів. «Власна» похибка — те саме для
перетворення, підібраного лише до цієї пари: вона показує, наскільки точно
пару взагалі описує поворот зі зсувом.
"""
import json
import os
import statistics
import subprocess
import sys

from check_accuracy import POSES
from run_bench import once

RUNS = 3
MEM_LIMIT_GB = 4.0


def measure(name, where, show_all):
    where = os.path.expanduser(where)
    runs = []
    for _ in range(RUNS):
        runs.append(once(where, [], MEM_LIMIT_GB))
        if runs[-1][2]:
            why = f"понад {MEM_LIMIT_GB} ГБ памʼяті" if runs[-1][3] else f"статус {runs[-1][2]}"
            print(f"FAIL {name}: програму зупинено, {why}", flush=True)
            return False
    r = subprocess.run([str(POSES), where], capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL {name}: poses завершився з кодом {r.returncode}: {r.stderr[-300:]}", flush=True)
        return False
    o = json.loads(r.stdout)
    wall, mem = statistics.median(x[0] for x in runs), max(x[1] for x in runs)
    sizes = " + ".join(str(len(g)) for g in o["groups"])
    print(f"{name}: сканів {len(o['files'])}, {wall:.2f} с, {mem:.2f} ГБ, "
          f"груп {len(o['groups'])} ({sizes}), звʼязків {len(o['edges'])}", flush=True)
    verdicts = {(c[0], c[1]): c for c in o["candidates"]}
    links = sorted(o["residuals"], key=lambda e: -e[3])
    print(f"  похибка звʼязків: медіана {statistics.median(e[3] for e in links):.2f} px, "
          f"найгірший {links[0][3]:.2f}, найбільша в точці {max(e[4] for e in links):.2f}")
    for i, j, n, layout, worst, own in links if show_all else links[:10]:
        c = verdicts[i, j]
        print(f"  {os.path.basename(o['files'][i])} – {os.path.basename(o['files'][j])}: "
              f"похибка {layout:.2f} px, найбільша {worst:.2f}, власна {own:.2f}; "
              f"точок {n}, NCC {c[6]:.2f}")
    for c in o["candidates"]:
        if c[10] != "Confirmed":
            print(f"  не використано {os.path.basename(o['files'][c[0]])} – "
                  f"{os.path.basename(o['files'][c[1]])}: {c[10]}, точок {c[2]}, NCC {c[6]:.2f}")
    return True


if __name__ == "__main__":
    show_all = "--all" in sys.argv[1:]
    sets = [a.split("=", 1) for a in sys.argv[1:] if a != "--all"]
    if not sets or any(len(s) != 2 for s in sets):
        sys.exit(__doc__)
    sys.exit(0 if all([measure(*s, show_all) for s in sets]) else 1)
