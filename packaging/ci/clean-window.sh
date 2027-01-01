#!/bin/sh
# In an empty container: the flatstitch package alone must bring every
# library the built-in window loads at run time (dpkg-shlibdeps cannot see
# those). The build machine has them all, so the smoke test there passes.
#   docker run --rm -v DIR-WITH-DEBS:/debs:ro -v THIS:/t.sh:ro IMAGE sh /t.sh
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -q > /dev/null
apt-get install -y -q --no-install-recommends /debs/flatstitch_*.deb > /dev/null
LIBS=$(grep -aoE 'lib(EGL|GL|X[A-Za-z0-9-]+|wayland-[a-z]+|xkbcommon[a-z0-9-]*)\.so\.[0-9]+' \
    /usr/lib/flatstitch/flatstitch-ui | sort -u)
[ -n "$LIBS" ]
for lib in $LIBS; do
    ldconfig -p | grep -q "^[[:space:]]$lib " || { echo "missing: $lib"; exit 1; }
done
apt-get install -y -q --no-install-recommends xvfb xauth libgl1-mesa-dri > /dev/null
code=0
LIBGL_ALWAYS_SOFTWARE=1 timeout 8 xvfb-run -a /usr/lib/flatstitch/flatstitch-ui || code=$?
# 124: still open when its time was up.
[ "$code" = 124 ] || { echo "the window closed by itself: $code"; exit 1; }
echo "window opens on a clean system"
