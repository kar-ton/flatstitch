#!/usr/bin/env bash
# Builds the three Debian packages of flatstitch 2 (TZ §6.2):
#   flatstitch      CLI, launcher, built-in (egui) interface, menu entry
#   flatstitch-gtk  GTK 4 interface      (Recommended by flatstitch)
#   flatstitch-qt   Qt 6 interface       (Suggested by flatstitch)
# OpenCV is linked statically (packaging/opencv/build-opencv.sh), so the
# only runtime dependencies are the toolkit and system libraries, which
# dpkg-shlibdeps works out from the binaries.
#
#   packaging/deb/build-deb.sh [--no-build] [--out DIR] [--suffix S] [--strict]
#
#   --suffix S  appended to the Debian revision, e.g. "~ubuntu22.04", so
#               builds for different releases can sit in one GitHub release
#   --strict    fail on lintian errors and warnings (CI)
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
HERE="$ROOT/packaging/deb"
OUT="$ROOT/target/debian"
BUILD=1
SUFFIX=""
STRICT=0
while [ $# -gt 0 ]; do
    case "$1" in
        --no-build) BUILD=0 ;;
        --out) OUT=$2; shift ;;
        --suffix) SUFFIX=$2; shift ;;
        --strict) STRICT=1 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

for tool in dpkg-deb dpkg-shlibdeps fakeroot; do
    command -v "$tool" >/dev/null || { echo "missing: $tool (apt install dpkg-dev fakeroot)" >&2; exit 1; }
done

# 2.0.0-alpha.1 -> 2.0.0~alpha.1: "~" sorts before the final release.
CRATE_VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n1)
UPSTREAM=${CRATE_VERSION/-/\~}
VERSION="$UPSTREAM-1$SUFFIX"
ARCH=$(dpkg --print-architecture)
MAINTAINER=$(head -n1 "$HERE/maintainer")
ICONS_SRC="$ROOT/packaging/icons/hicolor"

if [ "$BUILD" = 1 ]; then
    (cd "$ROOT" && cargo build --release --locked \
        -p flatstitch-cli -p flatstitch-launcher -p flatstitch-ui \
        -p flatstitch-gtk -p flatstitch-qt)
fi
BIN="$ROOT/target/release"

WORK="$ROOT/target/debian/work"
rm -rf "$WORK"
mkdir -p "$WORK" "$OUT"

# dpkg-shlibdeps wants to run inside a source tree with debian/control.
mkdir -p "$WORK/src/debian"
cat > "$WORK/src/debian/control" <<EOF
Source: flatstitch
Maintainer: $MAINTAINER

Package: flatstitch
Architecture: any
EOF
shlibs() {  # binaries... -> "libc6 (>= 2.34), ..."
    (cd "$WORK/src" && dpkg-shlibdeps -O "$@" 2>/dev/null) | sed -n 's/^shlibs:Depends=//p'
}

OPENCV_LICENSES="$ROOT/.opencv/opencv-5.0.0-static/share/licenses/opencv5"
[ -d "$OPENCV_LICENSES" ] || { echo "missing $OPENCV_LICENSES (run packaging/opencv/build-opencv.sh)" >&2; exit 1; }

# Common files of every package: copyright, third-party licenses (OpenCV
# and its bundled libraries, the Rust crates of these binaries), changelog.
doc_files() {  # pkgdir pkgname crates...
    local root=$1 pkg=$2
    local d="$root/usr/share/doc/$pkg"
    shift 2
    install -d "$d/third-party"
    sed -e "s/@MAINTAINER@/$MAINTAINER/" -e "s/@PACKAGE@/$pkg/" "$HERE/copyright.in" > "$d/copyright"
    chmod 644 "$d/copyright"
    install -m644 "$OPENCV_LICENSES"/* "$d/third-party/"
    local args=()
    for c in "$@"; do args+=(-p "$c"); done
    {
        echo "Rust crates statically linked into $pkg (name version: license)"
        echo
        (cd "$ROOT" && cargo tree "${args[@]}" -e normal --locked --prefix none \
            --format '{p}: {l}' 2>/dev/null) \
            | sed -e 's/ (\*)//' -e 's/ (proc-macro)//' -e 's/ (\/[^)]*)//' \
            | grep -v '^flatstitch' | sort -u
    } > "$d/third-party/rust-crates.txt"
    chmod 644 "$d/third-party/rust-crates.txt"
    # egui embeds fonts whose licenses must travel with them (OFL-1.1,
    # Ubuntu Font Licence, ...): ship the font crate's license texts.
    if printf '%s\n' "$@" | grep -qx flatstitch-ui; then
        local fonts
        fonts=$(cd "$ROOT" && cargo metadata --format-version 1 --locked | python3 -c '
import json, sys, os
for p in json.load(sys.stdin)["packages"]:
    if p["name"] == "epaint_default_fonts":
        print(os.path.join(os.path.dirname(p["manifest_path"]), "fonts"))')
        [ -d "$fonts" ] || { echo "egui font licenses not found" >&2; exit 1; }
        install -d "$d/third-party/egui-fonts"
        install -m644 "$fonts"/*.txt "$d/third-party/egui-fonts/"
    fi
    # Static OpenCV (TZ N-1) bundles libjpeg-turbo on purpose, and this is
    # not an upload to the Debian archive, so there are no bugs to close.
    install -d "$root/usr/share/lintian/overrides"
    cat > "$root/usr/share/lintian/overrides/$pkg" <<EOL
# OpenCV 5 is linked statically (one binary for every supported release).
$pkg: embedded-library libjpeg *
# Built outside the Debian archive: no ITP bug to close.
$pkg: initial-upload-closes-no-bugs *
EOL
    chmod 644 "$root/usr/share/lintian/overrides/$pkg"
    sed -e "s/@VERSION@/$VERSION/" -e "s/@MAINTAINER@/$MAINTAINER/" \
        -e "s/@DATE@/$(date -R)/" "$HERE/changelog.in" | gzip -9n > "$d/changelog.Debian.gz"
    chmod 644 "$d/changelog.Debian.gz"
}

finish() {  # pkgdir pkgname
    local p="$1"
    (cd "$p" && find . -type f ! -path './DEBIAN/*' -printf '%P\0' | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
    chmod 644 "$p/DEBIAN/md5sums"
    local size
    size=$(du -sk --exclude=DEBIAN "$p" | cut -f1)
    sed -i "s/@SIZE@/$size/" "$p/DEBIAN/control"
    find "$p" -type d -exec chmod 755 {} +
    fakeroot dpkg-deb -Zxz --build --root-owner-group "$p" "$OUT/${2}_${VERSION}_${ARCH}.deb" >/dev/null
    echo "built $OUT/${2}_${VERSION}_${ARCH}.deb"
}

# Loaded by the built-in window at run time, unseen by dpkg-shlibdeps;
# packaging/ci/clean-window.sh checks the list.
UI_DEPS="libegl1, libgl1, libwayland-client0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libxrender1"

# ---- flatstitch ------------------------------------------------------
P="$WORK/flatstitch"
install -d "$P/DEBIAN" "$P/usr/bin" "$P/usr/lib/flatstitch" "$P/usr/share/applications" \
    "$P/usr/share/man/man1" "$P/usr/share/icons"
install -m755 "$BIN/flatstitch" "$BIN/flatstitch-gui" "$P/usr/bin/"
install -m755 "$BIN/flatstitch-ui" "$P/usr/lib/flatstitch/"
install -m644 "$HERE/flatstitch.desktop" "$P/usr/share/applications/"
cp -r "$ICONS_SRC" "$P/usr/share/icons/"
find "$P/usr/share/icons" -type f -exec chmod 644 {} +
for m in flatstitch flatstitch-gui; do
    gzip -9n -c "$HERE/man/$m.1" > "$P/usr/share/man/man1/$m.1.gz"
    chmod 644 "$P/usr/share/man/man1/$m.1.gz"
done
doc_files "$P" flatstitch flatstitch-cli flatstitch-launcher flatstitch-ui
install -m644 "$ROOT/README.md" "$ROOT/README.uk.md" "$P/usr/share/doc/flatstitch/"
install -m755 "$HERE/postinst" "$P/DEBIAN/postinst"
DEPS=$(shlibs "$P/usr/bin/flatstitch" "$P/usr/bin/flatstitch-gui" "$P/usr/lib/flatstitch/flatstitch-ui")
cat > "$P/DEBIAN/control" <<EOF
Package: flatstitch
Version: $VERSION
Section: graphics
Priority: optional
Architecture: $ARCH
Depends: $DEPS, $UI_DEPS, curl
Recommends: flatstitch-gtk
Suggests: flatstitch-qt
Installed-Size: @SIZE@
Maintainer: $MAINTAINER
Description: stitch flat scanned images into one seamless TIFF
 flatstitch registers and blends overlapping flatbed-scanner tiles
 (technical drawings, maps, documents) into a single seamless TIFF.
 Unlike general panorama tools it fits a rigid rotation+translation model
 instead of a full homography, matching the physical reality of a flat
 scan and avoiding needless distortion of straight lines and text.
 .
 This package contains the command-line tool (flatstitch), the graphical
 launcher (flatstitch-gui, also in the application menu) and a built-in
 interface that works on every desktop. Native interfaces are in
 flatstitch-gtk (GNOME, Cinnamon, XFCE, MATE, Budgie) and flatstitch-qt
 (KDE Plasma, LXQt). Available in 10 languages.
EOF
finish "$P" flatstitch

# ---- flatstitch-gtk / flatstitch-qt ------------------------------------
toolkit_pkg() {  # name binary short long extra-depends recommends
    local name=$1 bin=$2 short=$3 long=$4 extra=$5 recommends=$6
    local P="$WORK/$name"
    install -d "$P/DEBIAN" "$P/usr/lib/flatstitch"
    install -m755 "$BIN/$bin" "$P/usr/lib/flatstitch/"
    doc_files "$P" "$name" "$bin"
    local deps
    deps=$(shlibs "$P/usr/lib/flatstitch/$bin")
    cat > "$P/DEBIAN/control" <<EOF
Package: $name
Version: $VERSION
Section: graphics
Priority: optional
Architecture: $ARCH
Depends: flatstitch (= $VERSION), $deps$extra
${recommends:+Recommends: $recommends
}Installed-Size: @SIZE@
Maintainer: $MAINTAINER
Description: $short
 $long
 .
 flatstitch-gui starts it automatically on the matching desktops; without
 it the built-in interface of the flatstitch package is used.
EOF
    finish "$P" "$name"
}
toolkit_pkg flatstitch-gtk flatstitch-gtk "GTK 4 interface for flatstitch" \
    "Native GTK 4 window for flatstitch, used on GNOME, Cinnamon, XFCE,
 MATE and Budgie." "" ""
toolkit_pkg flatstitch-qt flatstitch-qt "Qt 6 interface for flatstitch" \
    "Native Qt 6 window for flatstitch, used on KDE Plasma and LXQt." "" ""

if command -v lintian >/dev/null; then
    if [ "$STRICT" = 1 ]; then
        lintian --tag-display-limit 0 --fail-on error,warning "$OUT"/*_"${VERSION}"_"${ARCH}".deb
    else
        lintian --tag-display-limit 0 "$OUT"/*_"${VERSION}"_"${ARCH}".deb || true
    fi
elif [ "$STRICT" = 1 ]; then
    echo "lintian is required with --strict" >&2
    exit 1
fi
