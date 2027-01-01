# Changelog

## 2.1.0

- **Help in the window:** a "Help" button shows the steps, tips for good
  scans, what the messages mean, the version and links to GitHub.
- **Updates:** once a day, at start, the program asks GitHub for a new
  version and offers it in a bar above the toolbar: **Update**, **What's
  new**, **Later**. One click downloads the package for this system, checks
  the author's digital signature and installs it after you confirm
  administrator rights. A refusal, a broken download or a wrong signature
  leaves the installed version as it was. "Help" has a button to check at
  once and a switch for the daily check. The portable Windows version opens
  the download page instead. Version 2.0.0 cannot do this yet: install this
  one by hand.
- **Debian packages:** the `flatstitch` package now names the libraries its
  built-in window needs. On a system without them the window did not open.
  It also depends on `curl`, for the updates.

## 2.0.0

Rewritten in Rust. The options and settings of 1.1.0 still work, some with
new defaults; the picture and the file differ as described here.

### Correct results

- **False links:** every link between two scans is now checked by comparing
  the pixels of their overlap. Repeated labels no longer join unrelated
  drawings or shift the layout; an overlap too small or blank to check
  gives a warning and is not used.
- **Mixed scans:** grey, RGB and RGBA, 8 and 16 bits can be stitched
  together.
- **Seams:** a scan's weight now falls with the distance to its edge, also
  when it is not tilted. White scanner margins no longer show as a strip
  in the middle of the result.
- **Turned scans** no longer land half a pixel or more off.
- **Print scale:** resolution (dpi) and colour profile of the scans are kept
  in the result; scans that differ in them give a warning.
- **Same folder again:** earlier results in it are skipped instead of being
  stitched in.
- **No accidental overwriting:** an existing output file is replaced only
  with the new `--overwrite`, an input scan never.
- **Safe writing:** the result appears under its name only when complete, so
  a failure or a cancellation leaves the previous file as it was.
- Numeric options out of range are refused with exit code 2.

### Speed and memory

- **9 to 13 times faster:** 4 A4 scans at 300 dpi in 0.5 s instead of 4.5 s,
  12 in 1.2 s instead of 16.6 s (1.1.0 and this version on the same
  i7-14700KF).
- `--downscale` is `auto` by default: features are searched on copies of
  about 2 megapixels, and again at twice the resolution for a scan left
  without links. `--max-features` is 2000 instead of 8000, and
  `--reproj-thresh` is in pixels of the original scan.
- **Memory limit:** the number of scans processed at once follows the free
  memory; `--max-memory` sets the limit (default 70 % of what is free).
- **Smaller files:** `--compression` is `zlib` (Deflate) by default, 12–17 %
  smaller than LZW; `--compression lzw` gives the old format.
- **`--jobs`** now sets worker threads for all stages instead of processes.
- **`--timings`** prints the time of every stage.

### Interface and packages

- **Windows:** `.msi` installer and portable `.zip`; long and non-Latin
  paths supported.
- **Linux packages:** `flatstitch` (command line, launcher, built-in
  interface), `flatstitch-gtk` (GTK 4) and `flatstitch-qt` (Qt 6), built
  for Ubuntu 22.04, Ubuntu 24.04 and Debian 12. OpenCV is built in, so
  nothing is downloaded while installing; upgrading from 1.x removes the
  old `/opt/flatstitch` Python environment and keeps your settings.
- **Interfaces:** GTK 3 → GTK 4, Qt 5 → Qt 6, and the Tk interface is
  replaced by a built-in one (`--gui tk` still works and means it).
  `flatstitch-gui` still picks the interface from the desktop.
- **GUI:** a running stitch can be cancelled; progress covers every stage;
  the output name moves on to the next free one after each stitch, so a
  second run never overwrites the first.
- **GUI, quicker results:** scans are read and searched for features as soon
  as they are added, so pressing "Stitch" leaves only matching and
  blending; the preview of the result appears together with the file. Until
  then the scans may take up to 1 GB of memory.

## 1.1.0

Native GTK 3 and Qt 5 interfaces, chosen by desktop environment.

## 1.0.1

Rotated scans (90/180/270) and auto-orientation; transparent background
by default.

## 1.0.0

First release: rigid-transform scan stitcher, CLI and Tk GUI, 10 languages.
