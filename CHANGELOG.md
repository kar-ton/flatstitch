# Changelog

## 2.0.0 (unreleased; 2.0.0-alpha.1 on branch `rust-port`)

Rewritten in Rust. The options and the settings file are the same as in
1.1.0; the picture and the file differ as described here.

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
- **Faster at the same memory:** 4 scans of 8 MP in 2.24 s instead of
  3.25 s.
- **`--jobs`** now sets worker threads (pair matching, blending, TIFF
  compression) instead of processes.

- **Seams:** a scan's weight now falls with the distance to its edge, also
  when it is not tilted. White scanner margins no longer show as a strip
  in the middle of the result.
- **Smaller files:** `--compression` is `zlib` (Deflate) by default, 12–17 %
  smaller than LZW; `--compression lzw` gives the old format.
- **Print scale:** resolution (dpi) and colour profile of the scans are kept
  in the result; scans that differ in them give a warning.
- **Safe writing:** the result appears under its name only when complete, so
  a failure or a cancellation leaves the previous file as it was.

## 1.1.0

Native GTK 3 and Qt 5 interfaces, chosen by desktop environment.

## 1.0.1

Rotated scans (90/180/270) and auto-orientation; transparent background
by default.

## 1.0.0

First release: rigid-transform scan stitcher, CLI and Tk GUI, 10 languages.
