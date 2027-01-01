# flatstitch

*[Читати українською](README.uk.md)*

Stitches overlapping **flat scans** — drawings, maps, documents bigger
than the scanner glass — into one seamless TIFF. Like Microsoft ICE, but
made for scans: only rotation and shift between sheets, no perspective,
so lines stay straight and text stays sharp. Linux and Windows, GUI and
command line, 10 languages.

![Six scans become one sheet](docs/images/before-after.jpg)

![flatstitch at work](docs/images/demo.gif)

- **Any order, any layout** — a row, a grid or an irregular set; which
  scan borders which is found automatically.
- **Sheets turned by 90/180/270°** are handled, and the result is turned
  upright.
- **Lossless TIFF** (8/16-bit, colour or grey, transparent or white
  background) that keeps the scans' resolution, so it prints to scale;
  an existing file is replaced only with `--overwrite`, a scan never.
- **Fast**: 4 A4 scans at 300 dpi take 0.5 s, 12 take 1.2 s (i7-14700KF;
  version 1.1.0 needed 4.5 s and 16.6 s). Memory use is planned ahead and
  can be limited.

## Install

**Linux (Ubuntu 22.04+, Linux Mint 21+, Debian 12).** From
[Releases](https://github.com/kar-ton/flatstitch/releases) download
`flatstitch` and the interface for your desktop, matching your system
by the end of the name (`ubuntu24.04`, `ubuntu22.04`, `deb12`):

```bash
sudo apt install ./flatstitch_*ubuntu24.04_amd64.deb ./flatstitch-gtk_*ubuntu24.04_amd64.deb
```

| Package | Contains |
|---|---|
| `flatstitch` | `flatstitch` (CLI), `flatstitch-gui`, built-in interface — required |
| `flatstitch-gtk` | GTK 4 interface: GNOME, Cinnamon, XFCE, MATE, Budgie |
| `flatstitch-qt` | Qt 6 interface: KDE Plasma, LXQt |

Installing over 1.x removes the old Python environment and keeps your
settings.

**Windows 10/11 (x64).** From
[Releases](https://github.com/kar-ton/flatstitch/releases): the
`.msi` installer (Start menu, optional `PATH` and desktop shortcut,
"Open with" for images) or the portable `.zip`. The program is not
code-signed, so SmartScreen may warn on first start: **More info → Run
anyway**; check the file against `SHA256SUMS.txt` from the same release
(`Get-FileHash file.msi`).

**Updates.** Version 2.1.0 and later ask GitHub for a new release once a day
and offer it in the window: **Update** downloads the package, checks its
digital signature and installs it. **Help** has a switch for this and a
button to check at once. The portable version only opens the download page.

## Use

**GUI:** run *flatstitch* from the menu, drop in the scans, press
**Stitch**. On Linux it picks GTK, Qt or the built-in interface to match
your desktop; override with `flatstitch-gui --gui gtk|qt|ui`, and
`flatstitch-gui --detect` shows what it would pick and why.

| GTK (GNOME, Cinnamon, …) | Qt (KDE, LXQt) | Built-in (anything else, Windows) |
|---|---|---|
| ![GTK](docs/images/screenshot-gtk.png) | ![Qt](docs/images/screenshot-qt.png) | ![Built-in](docs/images/screenshot-builtin.png) |

**Command line:**

```bash
flatstitch ./scans/                      # -> ./scans/stitched.tiff
flatstitch a.png b.png c.png -o map.tiff
```

| Option | Purpose |
|---|---|
| `-o, --output` | output TIFF; default `stitched.tiff` (`stitched_2.tiff`, …) next to the first scan |
| `--detector sift\|orb` | sift (default) is more accurate, orb faster |
| `--min-inliers N` | points needed to link two scans (12); lower it for low-detail overlaps |
| `--downscale auto\|N` | search features on images N times smaller; auto (default) aims at about 2 megapixels per scan. Stitching stays full-size |
| `--background transparent\|white\|black` | uncovered corners: alpha channel (default) or painted |
| `--no-auto-orient` | don't turn the result by 90/180/270° |
| `--interpolation cubic\|linear\|lanczos4\|nearest` | cubic (default) avoids halos around text |
| `--compression zlib\|lzw\|none` | lossless TIFF compression (default zlib) |
| `--overwrite` | replace the output file if it exists; an input scan is never replaced |
| `--jobs N` | worker threads (default: all cores) |
| `--max-memory SIZE` | memory to use, e.g. `4G` (default: 70 % of what is free) |
| `--timings` | print time and calls per processing stage after the run |
| `--lang`, `-v` | interface language; verbose log |

Full list: `flatstitch --help` (on Linux also `man flatstitch`).

## Good scans

- **Scan at 300 dpi** for the best result and a 1:1 scale. At 600 dpi the
  picture has twice as many pixels along each side, and programs that
  ignore the dpi stored in the file show or print it twice as large.
- 15–30 % overlap between neighbours, with some detail (lines, text) in
  the overlap — a blank margin cannot be matched.
- Keep sheets straight (under ~1–2°): bigger tilts leave thin empty
  wedges at the edges.
- **"Images form N disconnected groups"** — some scans found no common
  detail with the rest; each group is saved separately (`_part1.tiff`,
  …). Increase the overlap or lower `--min-inliers`.
- **A link reported as unreliable** — the overlap is too small or blank to
  confirm that the two scans belong together, so it is not used.
- A folder can be stitched again: earlier results of flatstitch in it are
  skipped.
- Only the first page of a multi-page TIFF is read; save each scan to a
  file of its own.
- Office scanners move the lamp unevenly. On real 300 dpi scans the same
  line in two scans differed by up to 3 pixels (0.25 mm); rotation and
  shift cannot remove that.

## How it works

SIFT/ORB features on a reduced copy of every scan → quick selection of
the pairs that may overlap → matching with a rigid-transform RANSAC →
every link checked by comparing the pixels of the overlap → layout refined
by bundle adjustment → scans warped once, blended with a sharp
distance-based seam and compressed strip by strip. Accuracy is checked on
synthetic sets with known positions: corners stay within 0.15 px, with no
false links.

## Building from source

Needs Rust, CMake, Ninja, a C++ compiler and libclang
(`packaging/ci/install-linux-deps.sh` installs them on Debian/Ubuntu):

```bash
packaging/opencv/build-opencv.sh   # once: static OpenCV 5 into .opencv/
cargo build --release
cargo test --release
packaging/deb/build-deb.sh         # .deb files into target/debian/
```

Windows: `packaging/windows/build-opencv.ps1`, then
`packaging/windows/build.ps1`. Some tests need test data generated
by `tests/tools/` (see `tests/tools/requirements.txt`); without it they
are skipped. New translations go to `flatstitch/locales/<code>.json`;
`cargo test -p flatstitch-i18n` checks they are complete.

## License

MIT — see [LICENSE](LICENSE). Changes: [CHANGELOG.md](CHANGELOG.md).
