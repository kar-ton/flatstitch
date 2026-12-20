# flatstitch

*[Читати українською](README.uk.md)*

A tool for Linux and Windows (CLI + GUI) that stitches scanned images
into one seamless TIFF. Functionally aimed at the same job as Microsoft
ICE (Image Composite Editor), but deliberately narrowed to one specific
case: **stitching flat scans**, not photo panoramas.

<img width="1080" height="866" alt="image" src="https://github.com/user-attachments/assets/15c7786c-d500-4b58-a92e-8f7a92970461" />
<img width="1100" height="866" alt="зображення" src="https://github.com/user-attachments/assets/f5a2d447-8357-40d8-9ba6-512bf67390ad" />
<img width="1089" height="856" alt="зображення" src="https://github.com/user-attachments/assets/3684462f-d351-43b2-80bf-4459fc7893ba" />

Version 2 is a rewrite in Rust: one self-contained program instead of a
Python environment, nothing is downloaded during installation, and it
runs on Windows too. The stitching itself is the same as in 1.1.0 — every
change is checked automatically against 1.1.0's results.

There are two ways to run it, both built on the same core:
- **`flatstitch-gui`** — a full graphical interface: add scans (button or
  drag-and-drop), tune the settings, hit "Stitch" and watch progress and
  the result right in the window; a running job can be cancelled. On
  Linux it **adapts to your desktop**: native GTK 4 on GNOME, Cinnamon,
  XFCE, MATE and Budgie, native Qt 6 on KDE Plasma and LXQt, and a
  built-in interface everywhere else (see
  [Choosing the interface](#choosing-the-graphical-interface-linux)).
- **`flatstitch`** — a command-line version, handy for scripting and
  batch processing.

Available in 10 languages (auto-detected from your system locale, or
choose explicitly): English, Ukrainian, Spanish, French, German,
Portuguese (Brazil), Italian, Polish, Simplified Chinese, and Japanese.

## Installing on Linux (.deb)

Download the packages for your system from
[Releases](https://github.com/kar-ton/flatstitch/releases) — the part
after `~` in the file name says which one:

| File suffix | System |
|---|---|
| `~ubuntu24.04` | Ubuntu 24.04 and newer, Linux Mint 22 |
| `~ubuntu22.04` | Ubuntu 22.04, Linux Mint 21 |
| `~deb12` | Debian 12 |

```bash
sudo apt install ./flatstitch_2.0.0-1~ubuntu24.04_amd64.deb \
                 ./flatstitch-gtk_2.0.0-1~ubuntu24.04_amd64.deb
```

| Package | What it is | When you need it |
|---|---|---|
| `flatstitch` | `flatstitch`, `flatstitch-gui`, the built-in interface, menu entry | always |
| `flatstitch-gtk` | GTK 4 interface | GNOME, Cinnamon, XFCE, MATE, Budgie (installed automatically as recommended) |
| `flatstitch-qt` | Qt 6 interface | KDE Plasma, LXQt |

OpenCV is built into the program, so no image-processing libraries are
pulled in. **Upgrading from 1.x:** just install over it; the old Python
environment in `/opt/flatstitch` is removed automatically. Settings and
the language choice (`~/.config/flatstitch/config.json`) are kept.

Uninstalling:

```bash
sudo apt remove flatstitch flatstitch-gtk flatstitch-qt
```

**If `apt install ./file.deb` reports it can't read the file** (`_apt`
couldn't access it) — home directories are usually not readable by apt's
download user. It's harmless: apt falls back to reading the file as root.

**About the menu icon**: right after installing, some desktop shells
(Cinnamon included) only pick up a brand-new application entry on their
next restart or login; this is normal, not a sign anything went wrong.

## Installing on Windows

Download from [Releases](https://github.com/kar-ton/flatstitch/releases)
either:
- **`flatstitch-<version>-x64.msi`** — the installer: Program Files, a
  Start menu entry, optionally a desktop shortcut and `flatstitch.exe` on
  `PATH`, and "Open with → flatstitch" for TIFF/PNG/JPEG/BMP (it does not
  take over the default program for any type). Uninstall from
  *Settings → Apps*.
- **`flatstitch-<version>-windows-x64.zip`** — portable: unpack anywhere
  and run `flatstitch-gui.exe`; `flatstitch.exe` is the command-line
  version.

Windows 10 22H2 or 11, 64-bit. Nothing else needs to be installed.

**"Windows protected your PC" (SmartScreen).** The program is not signed
with a paid code-signing certificate, so on first start Windows may show
this warning for a newly downloaded file. Click **More info → Run
anyway**. To check the file is the one published, compare its SHA-256
(`Get-FileHash flatstitch-*.msi` in PowerShell) with `SHA256SUMS.txt`
from the same release.

Paths longer than 260 characters and non-Latin characters in file names
(Cyrillic, CJK, ...) are supported.

## Choosing the graphical interface (Linux)

`flatstitch-gui` looks at the running desktop (`XDG_CURRENT_DESKTOP`, with
`XDG_SESSION_DESKTOP` / `DESKTOP_SESSION` as fallbacks) and starts the
matching interface:

| Desktop | Interface | Package |
|---|---|---|
| GNOME, Cinnamon, XFCE, MATE, LXDE, Budgie, Pantheon, Unity | GTK 4 | `flatstitch-gtk` |
| KDE Plasma, LXQt, Deepin | Qt 6 | `flatstitch-qt` |
| anything else (sway, i3, COSMIC, unknown, ...) | built-in | included in `flatstitch` |

If the preferred interface is not installed or cannot start, it falls
back to the other native one and finally to the built-in one, so the GUI
always starts. All interfaces offer the same features and share the
same settings and language choice (`~/.config/flatstitch/config.json`).
Override the automatic choice if you prefer another one:

```bash
flatstitch-gui --gui qt            # gtk | qt | ui | auto ("tk" from 1.x means ui)
FLATSTITCH_GUI=ui flatstitch-gui   # same, via the environment
flatstitch-gui --detect            # just print what would be used, and why
```

or set `"gui": "gtk"` in `~/.config/flatstitch/config.json`.

## Building from source

You need Rust (via [rustup](https://rustup.rs)), CMake, Ninja, a C++
compiler and libclang; on Debian/Ubuntu `packaging/ci/install-linux-deps.sh`
installs everything, including the GTK 4 and Qt 6 development files.

```bash
packaging/opencv/build-opencv.sh   # once: static OpenCV 5 into .opencv/
cargo build --release              # target/release/flatstitch, flatstitch-gui, ...
cargo test --release
packaging/deb/build-deb.sh         # the three .deb files into target/debian/
```

On Windows, in a *Developer PowerShell for VS*:
`packaging/windows/build-opencv.ps1`, then `packaging/windows/build.ps1`
(the `.zip`, and the `.msi` if the WiX 5 tool is installed).

The parity tests compare the results with Python 1.1.0; they need the
test scans and reference results, which are generated rather than stored
in git:

```bash
python3 -m venv .venv && .venv/bin/pip install -r tests/tools/requirements.txt
.venv/bin/python tests/tools/gen_fixtures.py
.venv/bin/python tests/tools/make_golden.py
```

Without them those tests are skipped. CI does all of this on every push.

## Quick start

`flatstitch` can be called from any directory — input/output paths are
resolved relative to wherever you currently are:

```bash
flatstitch scan1.png scan2.png scan3.png

# or pass an entire folder of scans:
flatstitch ./scans/
```

**Where the result is saved:** if `-o` isn't given, the file is saved
automatically as `stitched.tiff` in the same folder as the first input
scan (or `stitched_2.tiff`, `stitched_3.tiff`, ... if that name is
already taken — an existing file is never silently overwritten). To set
the path yourself:

```bash
flatstitch ./scans/ -o /other/path/result.tiff
```

In the GUI, the "Save as" field is filled in automatically with the
same path as soon as you add the first scans, and you're free to edit it
or pick a different one via "Browse...".

The order of files on the command line **doesn't matter** — the tool
figures out on its own which scans border which, from shared features
(lines, text, image detail), the same way ICE does. This works for a
single row of scans, a grid (rows×columns), or even an arbitrary,
unknown-in-advance layout.

## How it works (briefly)

1. **Feature search** — SIFT (default) or ORB on each scan.
2. **Matching every pair of scans** — for each pair, shared points are
   found, and a rigid transform (rotation+translation) is estimated via
   RANSAC with adaptive early stopping (fewer iterations once a model is
   already confidently good), to discard false matches. With multiple
   CPU cores, pairs are compared in parallel (`--jobs`) - this is the
   part that grows as n² with scan count, so parallelism helps most as
   the number of scans grows.
3. **Building a shared layout** — the reliable pairs are used to build
   an initial "tree" placing every scan in shared coordinates, and then
   (with 3+ linked scans) a global refinement (bundle adjustment) runs:
   all scans are simultaneously nudged so the total error across *every*
   found pair (not just the "tree") is minimized. This removes the error
   accumulation that otherwise builds up when there are many scans
   chained together.
4. **Streaming projection onto the canvas and blending** — each scan is
   read from disk one at a time, warped onto *its own* small area of the
   shared canvas (`warpAffine` with cubic interpolation — never any
   projective distortion), and immediately added into two running
   accumulators, then freed from memory - at any moment, at most one
   scan plus the canvas itself is held in memory, not one canvas-sized
   copy per scan (see "Performance" below for why this matters). In
   overlap zones, pixels are blended with a weight based on distance to
   the scan's own edge, sharpened toward a nearly "hard" seam — this
   keeps lines and text sharp, unlike wide feathering or multi-band
   blending, which visibly blur thin lines/text.
5. **Cropping and saving** — the canvas is cropped to the area that's
   actually filled (empty margins from a slight rotation are trimmed),
   and the result is saved as TIFF (LZW by default, lossless; large
   results are automatically saved as BigTIFF).

## Output background and orientation

**The background is transparent by default.** Areas of the canvas that no
scan covers - normally just thin wedges at the edges where a sheet sat
slightly crooked on the glass - are written as an alpha channel instead
of being painted in. Color output becomes RGBA, grayscale becomes
gray+alpha, at both 8 and 16 bits. The alpha is tagged as unassociated
(straight, not premultiplied), and the RGB underneath the transparent
pixels is still filled with white, so a viewer or tool that ignores the
alpha channel shows exactly what 1.0.0 produced rather than a black
border. `--background white` or `--background black` paints those areas
in and writes no alpha at all.

Costs, measured rather than assumed (16 scans, ~5400x4000 canvas):

| | opaque | transparent |
|---|---|---|
| peak RAM | 1188304 KB | 1188376 KB (+0.006%) |
| time | 78.6 s | 79.6 s |
| output file | 6.96 MB | 8.97 MB (+29%) |

Peak memory barely moves because the alpha channel is attached *after*
the float32 accumulators are freed, so it never coexists with the
pipeline's real high-water mark. On a smaller repeated benchmark
(5 runs, best-of) transparency cost about 3% of runtime. The honest cost
is the **file size**: a fourth channel that LZW compresses well but not
to nothing. If output size matters more than transparency, use
`--background white`.

**Rotated scans (90/180/270) and auto-orientation.** Scans placed
sideways or upside-down on the glass are handled, and this costs
essentially nothing - which is worth explaining, because it's a property
of the design rather than a feature that had to be bolted on:

- SIFT and ORB descriptors are *rotation-invariant* by construction, so
  a sideways scan's features match an upright neighbour's directly.
- The geometric model is a rigid transform with a full 2x2 rotation
  matrix, so 90 degrees is no harder to express than 0.5 degrees.

Measured on identical tiles, one set upright and one set rotated
90/180/270 (single CPU, 5 repeats, best-of):

| | upright | rotated 90/180/270 |
|---|---|---|
| SIFT | 6.92 s, 6/6 pairs matched | 7.07 s, 6/6 pairs matched |
| ORB | 3.58 s, 6/6 pairs matched | 3.53 s, 6/6 pairs matched |
| peak RAM | 421716 KB | 421780 KB |

Inlier counts were within a few percent either way (SIFT: 797/776/688...
upright vs 806/804/668... rotated), so matching quality does not
degrade.

What *did* need fixing is subtler and was found by testing rather than
by reasoning: the layout is built relative to one reference scan, so the
canvas inherits **that** scan's orientation. Stitching was always
correct, but if the reference happened to be the sideways one, every
other tile was rotated to match it and the finished sheet came out
sideways with the text on its side.

So the canvas is now turned by a multiple of 90 degrees such that the
majority of tiles end up the way they were scanned. Because only exact
quarter turns are applied, there is no extra resampling - each tile is
warped exactly once either way - and the step itself takes about
**136 microseconds for 64 tiles**. When all scans already agree (the
ordinary case) the chosen angle is 0 and nothing changes whatsoever, so
existing behavior is untouched.

This is a heuristic, not magic: it assumes most sheets were placed
upright, since geometry alone cannot tell which way a document is
"supposed" to face. With no majority - say four tiles at four different
rotations - it declines to guess and leaves the orientation alone. Ties
resolve to no change. `--no-auto-orient` turns it off entirely.

## Performance and memory

- **Memory does not grow with the number of scans.** Each scan is warped
  only into its own area of the canvas and immediately added to shared
  float32 accumulators, then freed, so memory depends on the canvas size
  plus the size of *one* scan. Scans are read from disk again for
  stitching instead of being kept in memory after feature search.
- **Version 2 is faster than 1.1.0 and uses no more memory.** Measured on
  the same machine with the same settings: 4 scans of 8 MP took 2.24 s
  against 3.25 s in 1.1.0, at 95% of its peak memory; the small test sets
  run about 2.5× faster at 68–77% of the memory.
- **What runs in parallel** (`--jobs N`, GUI: "Parallel processes"; all
  CPU cores by default): matching of scan pairs — the part that grows as
  n² with scan count — warping and blending, and TIFF compression.
  Feature detection goes one scan at a time (OpenCV parallelises SIFT
  inside each scan): SIFT's scale pyramid is many times the size of the
  scan, so detecting several at once would multiply peak memory.
- **RANSAC stops early when it's safe to** (the standard adaptive formula
  based on the current inlier ratio), instead of always running a fixed
  3000 iterations.
- **Interpolation defaults to `cubic`, not `lanczos4`.** Lanczos is
  sharper on photographs, but its wide kernel produces a noticeable
  "ringing" effect - faint halos around sharp edges, which on scans of
  text and line drawings looks like faint shadows around letters and
  lines. Cubic keeps nearly the same sharpness with much less ringing.
  `--interpolation lanczos4/linear/nearest` if you want a different
  trade-off.

## Tips for a good result

- **15-30% overlap** between neighboring scans — same as ICE/panorama
  photography. Less than that, and there may not be enough shared
  features.
- **The overlap area needs detail** (lines, text, small objects). A
  blank, featureless area simply cannot be matched, in principle - this
  applies to any feature-based tool, not just this one.
- A large random rotation of the sheet on the glass (in testing, already
  visible from ±2°) leaves noticeable white "wedges" at the edges of the
  stitched result (the tool will warn about this in its output). With
  careful scanning (rotation under ~1°), this isn't noticeable.

## Main options

| Option | Purpose |
|---|---|
| `-o, --output` | path to the output TIFF. Optional - defaults to `stitched.tiff` in the first input's folder |
| `--detector sift\|orb` | feature detector; sift is more accurate, orb is faster |
| `--jobs N` | number of worker threads (pair matching, blending, compression). Default: all CPU cores |
| `--interpolation cubic\|linear\|lanczos4\|nearest` | interpolation method when rotating scans (see "Performance" above); default `cubic` |
| `--downscale N` | shrink images by this factor only for feature search (speeds up very large scans, barely affects final stitching quality since stitching itself always happens at full resolution) |
| `--min-inliers N` | how many agreeing points are needed to consider two scans linked (default 12; lower it if the overlap area has little detail) |
| `--no-bundle-adjust` | disable global refinement (only for very large sets, if speed matters more) |
| `--background transparent\|white\|black` | what to do with uncovered areas; `transparent` (default) writes an alpha channel, the others paint them in |
| `--no-auto-orient` | don't rotate the finished sheet to the majority orientation |
| `--compression lzw\|zlib\|none` | TIFF compression |
| `--lang` | interface language; auto-detected from the system locale by default |
| `-v` | verbose output (what matched what, how many inliers) |

Full list: `flatstitch --help` or `man flatstitch`

## If something goes wrong

- **"No pair of images could be matched"** — check that neighboring
  scans really do overlap and that the overlap area has detail; try
  lowering `--min-inliers`.
- **"The images form N disconnected groups"** — some scans didn't find
  shared features with the rest (not enough overlap, or no shared
  detail); each group is saved as a separate file (`_part1.tiff`,
  `_part2.tiff`, ...) so you don't lose the parts that did work.
- **Visible white wedges at the edges** — increase the overlap, or place
  the sheet on the glass more carefully.

## Adding a language

Translations live in `flatstitch/locales/<code>.json` — plain JSON, one
short key per UI string; they are built into the programs. To add a new
language:

1. Copy `flatstitch/locales/en.json` to `<code>.json` (use the language's
   base code, e.g. `nl` for Dutch, or `pt_BR`-style for a regional
   variant).
2. Translate every value; leave the `{placeholder}` names inside strings
   unchanged (they get filled in with numbers/paths/etc. at runtime).
3. Register it in `SUPPORTED_LANGUAGES` in
   `crates/flatstitch-i18n/src/lib.rs` (English and native display
   names), and add `GenericName[<code>]=`/`Comment[<code>]=` lines to
   `packaging/deb/flatstitch.desktop`.
4. Check it: `cargo test -p flatstitch-i18n` fails if any key or
   placeholder is missing or extra.

Right-to-left languages (Arabic, Hebrew, etc.) aren't included yet - a
good RTL experience needs some UI work beyond translating strings.
Contributions welcome.

## Limitations / possible future work

- Built for careful scanning: small tilts, plus sheets turned by
  90/180/270° (see "Output background and orientation"). The finished
  sheet is only ever straightened by quarter turns.
- All image pairs are compared against each other (O(n²)) - with
  `--jobs` this scales fine to dozens of scans; for hundreds, a
  candidate pre-filter (to avoid checking literally every pair) would be
  worth adding.
- The seam is built via "sharpened" distance-based feathering, not a
  full optimal-seam search (graph cut) - for document scans this is
  usually enough, but for tricky cases (fine text sitting exactly on the
  overlap boundary) true seam-carving would do better.
- Bundle adjustment uses a dense Jacobian - fast for single digits to a
  few dozen scans; hundreds would want a sparse one.

## License

MIT — see [LICENSE](LICENSE).
