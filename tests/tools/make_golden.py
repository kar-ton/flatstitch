#!/usr/bin/env python3
"""Record reference ("golden") results of the Python flatstitch v1.1.0
pipeline for every fixture set, for the Rust port's parity tests.

For each set it writes tests/golden/<set>/:
  edges.json    - every edge with its inlier correspondences and the
                  tile sizes, so the Rust pose graph / bundle adjustment /
                  canvas can be checked against Python without OpenCV
                  (large, not committed)
  golden.json   - pairwise edges (i, j, inliers, theta, t), per-group
                  initial and bundle-adjusted poses, auto-orient angle,
                  canvas size, output shape/dtype/channels, written parts
  stitched*.tiff - the reference output image(s) (not committed)

Run with an interpreter that has the Python requirements installed:

    /opt/flatstitch/venv/bin/python3 tests/tools/make_golden.py
"""
from __future__ import annotations

import json
import logging
import math
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

import cv2  # noqa: E402
import numpy as np  # noqa: E402
import tifffile  # noqa: E402

from flatstitch import compositor, pipeline, registration  # noqa: E402
from flatstitch.cli import gather_input_paths  # noqa: E402

FIXTURES = ROOT / "tests" / "fixtures"
GOLDEN = ROOT / "tests" / "golden"


def pose_json(poses: dict) -> dict:
    return {str(k): {"theta_deg": math.degrees(math.atan2(r[1, 0], r[0, 0])),
                     "tx": float(t[0]), "ty": float(t[1])}
            for k, (r, t) in sorted(poses.items())}


def record(set_dir: Path) -> None:
    paths = gather_input_paths([str(set_dir)])
    out_dir = GOLDEN / set_dir.name
    out_dir.mkdir(parents=True, exist_ok=True)

    # Re-run the pipeline stages one by one to capture intermediates,
    # using exactly the defaults pipeline.stitch() uses.
    feats, shapes, _dtypes = pipeline._detect_all_features(paths, "sift", 8000, 1.0)
    edges = registration.register_all_pairs(feats, method="sift", ratio=0.75,
                                            reproj_thresh=3.0, min_inliers=12,
                                            coord_scale=1.0, n_jobs=1)
    groups = registration.connected_components(len(paths), edges)
    rec = {
        "inputs": [Path(p).name for p in paths],
        "features": [int(len(f["points"])) for f in feats],
        "edges": [{"i": e.i, "j": e.j, "inliers": e.num_inliers,
                   "theta_deg": math.degrees(math.atan2(e.r[1, 0], e.r[0, 0])),
                   "tx": float(e.t[0]), "ty": float(e.t[1])} for e in edges],
        "groups": [],
    }
    for group in groups:
        gset = set(group)
        gedges = [e for e in edges if e.i in gset and e.j in gset]
        tree = registration.build_max_spanning_tree(len(paths), gedges)
        init = registration.compute_initial_poses(len(paths), tree, ref_index=group[0])
        ba = (registration.bundle_adjust(len(paths), gedges, init, ref_index=group[0])
              if len(group) > 2 else init)
        oriented, deg = registration.snap_output_orientation(ba, group)
        (cw, ch), _off, _m = compositor.compute_canvas(shapes, oriented)
        rec["groups"].append({
            "members": group,
            "tree": [[e.i, e.j] for e in tree],
            "initial_poses": pose_json(init),
            "ba_poses": pose_json(ba),
            "auto_orient_deg": deg,
            "final_poses": pose_json(oriented),
            "canvas": [cw, ch],
        })

    # Full run through the public entry point for the reference image(s).
    written = pipeline.stitch(paths, str(out_dir / "stitched.tiff"), n_jobs=1)
    rec["outputs"] = []
    for w in written:
        img = tifffile.imread(w)
        rec["outputs"].append({"file": Path(w).name, "shape": list(img.shape),
                               "dtype": str(img.dtype)})
    (out_dir / "golden.json").write_text(json.dumps(rec, indent=2))
    (out_dir / "edges.json").write_text(json.dumps({
        "shapes": [[int(w), int(h)] for (h, w) in shapes],
        "edges": [{"i": e.i, "j": e.j, "inliers": e.num_inliers,
                   "r": e.r.tolist(), "t": e.t.tolist(),
                   "src": e.src_pts.astype(float).tolist(),
                   "dst": e.dst_pts.astype(float).tolist()} for e in edges],
    }))
    print(f"{set_dir.name}: {len(edges)} edges, {len(groups)} group(s), "
          f"outputs={[o['file'] for o in rec['outputs']]}")


def main() -> int:
    logging.basicConfig(level=logging.WARNING)
    sets = sorted(p for p in FIXTURES.iterdir() if p.is_dir())
    if not sets:
        print("no fixtures - run tests/tools/gen_fixtures.py first", file=sys.stderr)
        return 1
    print(f"OpenCV {cv2.__version__}, NumPy {np.__version__}")
    for s in sets:
        record(s)
    return 0


if __name__ == "__main__":
    sys.exit(main())
