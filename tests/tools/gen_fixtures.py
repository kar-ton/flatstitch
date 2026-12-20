#!/usr/bin/env python3
"""Generate deterministic synthetic scan-tile fixtures for flatstitch tests.

Each fixture set is cut from a procedurally drawn "technical drawing"
(lines, boxes, circles, text, faint paper grain) as a handful of
overlapping tiles, each with a small rotation - like sheets placed
slightly crooked on a flatbed scanner. The ground-truth pose of every
tile is written to truth.json so tests can sanity-check registration
independently of any reference implementation.

Output is fully determined by the seeds below, so the images are not
committed to git; run this once (CI does) before the parity tests:

    python3 tests/tools/gen_fixtures.py [OUT_DIR]   # default tests/fixtures
"""
from __future__ import annotations

import json
import math
import sys
from pathlib import Path

import cv2
import numpy as np
import tifffile


def draw_base(w: int, h: int, seed: int, text: bool = True) -> np.ndarray:
    """RGB uint8 'drawing' with plenty of distinctive local structure.
    text=False leaves out the lettering: identical glyphs in the same font
    produce genuine cross-image SIFT matches, which would join drawings
    that are meant to be unrelated (see the "disconnected" set)."""
    rng = np.random.default_rng(seed)
    img = np.full((h, w, 3), 245, np.uint8)
    # Paper grain: low-amplitude noise, blurred so it is not pure white noise.
    grain = rng.normal(0, 6, (h, w)).astype(np.float32)
    grain = cv2.GaussianBlur(grain, (0, 0), 1.2)
    img = np.clip(img.astype(np.float32) + grain[..., None], 0, 255).astype(np.uint8)

    def color():
        return tuple(int(c) for c in rng.integers(0, 140, 3))

    for _ in range(w * h // 9000):
        p1 = tuple(int(v) for v in rng.integers(0, [w, h]))
        p2 = tuple(int(v) for v in (np.array(p1) + rng.integers(-300, 300, 2)))
        cv2.line(img, p1, p2, color(), int(rng.integers(1, 4)), cv2.LINE_AA)
    for _ in range(w * h // 30000):
        p1 = tuple(int(v) for v in rng.integers(0, [w, h]))
        p2 = tuple(int(v) for v in (np.array(p1) + rng.integers(20, 200, 2)))
        cv2.rectangle(img, p1, p2, color(), int(rng.integers(1, 3)), cv2.LINE_AA)
    for _ in range(w * h // 40000):
        c = tuple(int(v) for v in rng.integers(0, [w, h]))
        cv2.circle(img, c, int(rng.integers(8, 90)), color(), int(rng.integers(1, 3)), cv2.LINE_AA)
    words = ["FLATSTITCH", "A-A", "R12.5", "M8x1.25", "SCALE 1:2", "DWG-0042",
             "SHEET 3/7", "TOL ±0.1", "45°", "Ø30", "DETAIL B", "REV C"]
    for _ in range(w * h // 12000 if text else 0):
        org = tuple(int(v) for v in rng.integers(0, [w, h]))
        text = words[int(rng.integers(len(words)))]
        cv2.putText(img, text, org, cv2.FONT_HERSHEY_SIMPLEX,
                    float(rng.uniform(0.4, 1.4)), color(), int(rng.integers(1, 3)), cv2.LINE_AA)
    return img


def cut_tile(base: np.ndarray, center_xy, size_wh, angle_deg: float) -> tuple[np.ndarray, dict]:
    """Cut a size_wh tile whose centre sits at center_xy on the base,
    rotated by angle_deg. Returns (tile, pose) where pose maps tile
    pixel coords -> base coords: base = R @ p + t.
    """
    w, h = size_wh
    a = math.radians(angle_deg)
    c, s = math.cos(a), math.sin(a)
    r = np.array([[c, -s], [s, c]])
    t = np.array(center_xy, float) - r @ np.array([w / 2.0, h / 2.0])
    m = np.hstack([r, t.reshape(2, 1)])  # tile -> base (dst -> src)
    tile = cv2.warpAffine(base, m, (w, h), flags=cv2.INTER_CUBIC | cv2.WARP_INVERSE_MAP,
                          borderMode=cv2.BORDER_REPLICATE)
    return tile, {"theta_deg": angle_deg, "tx": float(t[0]), "ty": float(t[1])}


def grid_layout(base_w, base_h, cols, rows, tile_w, tile_h, rng, max_angle):
    """Tile centres on a regular grid covering the base, small jitter."""
    out = []
    for r in range(rows):
        for c in range(cols):
            cx = tile_w / 2 + c * (base_w - tile_w) / max(1, cols - 1)
            cy = tile_h / 2 + r * (base_h - tile_h) / max(1, rows - 1)
            cx += rng.uniform(-10, 10)
            cy += rng.uniform(-10, 10)
            out.append(((cx, cy), float(rng.uniform(-max_angle, max_angle))))
    return out


def write(path: Path, img: np.ndarray) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.suffix in (".tif", ".tiff"):
        photometric = "rgb" if img.ndim == 3 and img.shape[2] >= 3 else "minisblack"
        tifffile.imwrite(str(path), img, photometric=photometric, compression="zlib")
    else:
        if img.ndim == 3 and img.shape[2] == 3:
            img = cv2.cvtColor(img, cv2.COLOR_RGB2BGR)
        elif img.ndim == 3 and img.shape[2] == 4:
            img = cv2.cvtColor(img, cv2.COLOR_RGBA2BGRA)
        cv2.imwrite(str(path), img)


def make_set(out: Path, name: str, base: np.ndarray, layout, tile_wh, ext: str,
             convert=lambda t: t, extra_rot90: dict | None = None) -> None:
    d = out / name
    truth = {"tiles": []}
    for k, (center, angle) in enumerate(layout):
        tile, pose = cut_tile(base, center, tile_wh, angle)
        rot = (extra_rot90 or {}).get(k, 0)
        if rot:
            # Physically turning the sheet by 90/180/270 before scanning.
            tile = np.rot90(tile, k=rot // 90).copy()
        fname = f"tile_{k:02d}{ext}"
        write(d / fname, convert(tile))
        truth["tiles"].append({"file": fname, "pose_in_base": pose, "rot90_ccw": rot})
    (d / "truth.json").write_text(json.dumps(truth, indent=2))
    print(f"{name}: {len(layout)} tiles -> {d}")


def main(argv: list[str]) -> int:
    out = Path(argv[1]) if len(argv) > 1 else Path(__file__).resolve().parents[1] / "fixtures"
    rng = np.random.default_rng(2026)

    # 1) 2x2 grid, 8-bit RGB PNG.
    base = draw_base(1400, 1000, seed=1)
    make_set(out, "grid4_rgb8", base,
             grid_layout(1400, 1000, 2, 2, 820, 620, rng, 1.5), (820, 620), ".png")

    # 2) 3x3 grid, 16-bit grayscale TIFF (exercises bundle adjustment loops).
    base = draw_base(1800, 1400, seed=2)
    to_gray16 = lambda t: (cv2.cvtColor(t, cv2.COLOR_RGB2GRAY).astype(np.uint16) * 257)
    make_set(out, "grid9_gray16", base,
             grid_layout(1800, 1400, 3, 3, 760, 620, rng, 2.0), (760, 620), ".tif", to_gray16)

    # 3) Strip of 3, middle tile scanned upside down, last one sideways:
    #    majority stays upright, so auto-orient must leave the result as is.
    base = draw_base(1900, 700, seed=3)
    make_set(out, "strip3_rot", base,
             grid_layout(1900, 700, 3, 1, 800, 700, rng, 1.0), (800, 700), ".png",
             extra_rot90={1: 180, 2: 90})

    # 4) Reference tile sideways, the others upright: auto-orient must
    #    rotate the canvas back by 90 degrees.
    base = draw_base(1400, 1000, seed=4)
    make_set(out, "grid4_ref_rot90", base,
             grid_layout(1400, 1000, 2, 2, 820, 620, rng, 1.0), (820, 620), ".png",
             extra_rot90={0: 90})

    # 5) RGBA input (alpha must be dropped on load).
    base = draw_base(1300, 700, seed=5)
    to_rgba = lambda t: np.dstack([t, np.full(t.shape[:2], 255, np.uint8)])
    make_set(out, "pair_rgba", base,
             grid_layout(1300, 700, 2, 1, 800, 700, rng, 1.0), (800, 700), ".png", to_rgba)

    # 6) Two unrelated pairs in one folder -> two output parts.
    d = out / "disconnected"
    for gi, seed in enumerate((6, 7)):
        base = draw_base(1300, 700, seed=seed, text=(gi == 0))
        tmp = out / f"_tmp_disc{gi}"
        make_set(out, tmp.name, base,
                 grid_layout(1300, 700, 2, 1, 800, 700, rng, 1.0), (800, 700), ".png")
        d.mkdir(parents=True, exist_ok=True)
        for f in sorted(tmp.glob("tile_*.png")):
            f.rename(d / f"g{gi}_{f.name}")
        (tmp / "truth.json").rename(d / f"truth_g{gi}.json")
        tmp.rmdir()
    print(f"disconnected: 4 tiles -> {d}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
