#!/usr/bin/env python3
"""П-8: швидкість гілки проти main на тій самій машині. Код виходу 1 за сповільнення.

    python tests/bench/compare.py ЗБІРКА_MAIN                 # s4 і s12
    python tests/bench/compare.py ЗБІРКА_MAIN s4 --runs 5

Перевіряється програма з FLATSTITCH_BIN (типово target/release/flatstitch).
Запуски чергуються (main, гілка, гілка, main, ...), щоб зміни навантаження
машини діяли на обидві збірки однаково. Порівнюється медіана часу; памʼять
лише показується. Набори створює gen_sets.py; лише Linux, як run_bench.py.
"""
import argparse
import os
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run_bench import BIN, SETS, once  # noqa: E402


def measure(name, base, head, runs, mem_limit):
    """Медіани часу й найбільша памʼять: {"main": (с, ГБ), "branch": (с, ГБ)}."""
    res = {"main": [], "branch": []}
    for r in range(runs):
        order = [("main", base), ("branch", head)]
        for label, binary in order if r % 2 == 0 else order[::-1]:
            wall, mem, status, killed = once(SETS / name, [], mem_limit, binary)
            if status:
                why = f"понад {mem_limit} ГБ памʼяті" if killed else f"статус {status}"
                sys.exit(f"FAIL {name}: збірка {label} зупинена, {why}")
            res[label].append((wall, mem))
    return {k: (statistics.median(w for w, _ in v), max(m for _, m in v))
            for k, v in res.items()}


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("base", type=Path, help="збірка flatstitch з main")
    ap.add_argument("sets", nargs="*", default=["s4", "s12"])
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--max-slowdown", type=float, default=0.20)
    ap.add_argument("--mem-limit", type=float, default=4.0)
    a = ap.parse_args()
    for name in a.sets:
        if not (SETS / name).exists():
            sys.exit(f"Немає набору: python tests/bench/gen_sets.py {name}")
    rows, failed = [], False
    for name in a.sets:
        m = measure(name, a.base, BIN, a.runs, a.mem_limit)
        (t0, m0), (t1, m1) = m["main"], m["branch"]
        change = t1 / t0 - 1
        ok = change <= a.max_slowdown
        failed |= not ok
        rows.append(f"| {name} | {t0:.2f} | {t1:.2f} | {change:+.0%} | {m0:.2f} | {m1:.2f} "
                    f"| {'ok' if ok else 'FAIL'} |")
        print(f"{'ok  ' if ok else 'FAIL'} {name}: main {t0:.2f} с, гілка {t1:.2f} с "
              f"({change:+.0%}, межа +{a.max_slowdown:.0%}); "
              f"памʼять {m0:.2f} -> {m1:.2f} ГБ", flush=True)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as f:
            f.write(f"### Швидкість гілки проти main (медіана {a.runs} запусків)\n\n"
                    "| Набір | main, с | гілка, с | Зміна | main, ГБ | гілка, ГБ | |\n"
                    "|---|---|---|---|---|---|---|\n" + "\n".join(rows) + "\n")
    sys.exit(1 if failed else 0)
