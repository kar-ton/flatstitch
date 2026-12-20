#!/bin/sh
# Installs the freshly built .deb files, checks that every program starts
# (GUI ones under Xvfb via --probe), stitches a fixture with the installed
# CLI, checks the launcher's choice per desktop, then removes everything.
#   packaging/ci/smoke-deb.sh <dir-with-debs> <fixture-dir>
set -eu
DEBS=$(cd "$1" && pwd)   # apt needs a path, not a bare name
FIXTURE=$2
SUDO=""
[ "$(id -u)" -eq 0 ] || SUDO="sudo"
export DEBIAN_FRONTEND=noninteractive

$SUDO apt-get install -y -q "$DEBS"/flatstitch_*.deb "$DEBS"/flatstitch-gtk_*.deb "$DEBS"/flatstitch-qt_*.deb

flatstitch --version
flatstitch-gui --version
test -f /usr/share/applications/flatstitch.desktop
test -f /usr/share/icons/hicolor/scalable/apps/flatstitch.svg

OUT=$(mktemp -d)
flatstitch --lang en "$FIXTURE" -o "$OUT/out.tiff"
test -s "$OUT/out.tiff"

for ui in gtk qt ui; do
    xvfb-run -a "/usr/lib/flatstitch/flatstitch-$ui" --probe
    echo "flatstitch-$ui --probe: ok"
done
check() {  # desktop expected
    got=$(XDG_CURRENT_DESKTOP=$1 xvfb-run -a flatstitch-gui --detect | cut -d' ' -f1)
    echo "XDG_CURRENT_DESKTOP=$1 -> $got"
    [ "$got" = "$2" ]
}
check GNOME gtk
check X-Cinnamon gtk
check KDE qt
check LXQt qt

$SUDO apt-get remove -y -q flatstitch-qt flatstitch-gtk flatstitch
test ! -e /usr/bin/flatstitch
rm -rf "$OUT"
echo "smoke test passed"
