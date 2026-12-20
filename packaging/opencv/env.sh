# Source this before `cargo build` to link the static OpenCV produced by
# build-opencv.sh instead of the system libopencv:
#     source packaging/opencv/env.sh
OPENCV_VERSION="${OPENCV_VERSION:-5.0.0}"
_repo="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/../.." && pwd)"
_prefix="${FLATSTITCH_OPENCV_PREFIX:-$_repo/.opencv/opencv-$OPENCV_VERSION-static}"
if [ ! -f "$_prefix/lib/libopencv_core.a" ]; then
    echo "static OpenCV not found in $_prefix - run packaging/opencv/build-opencv.sh" >&2
    return 1 2>/dev/null || exit 1
fi
export OPENCV_INCLUDE_PATHS="$_prefix/include/opencv5"
export OPENCV_LINK_PATHS="$_prefix/lib"
# Order matters for static archives: dependants first.
export OPENCV_LINK_LIBS="static=opencv_features,static=opencv_imgcodecs,static=opencv_imgproc,static=opencv_geometry,static=opencv_flann,static=opencv_core,static=liblibjpeg-turbo,static=liblibpng,static=liblibtiff,static=ipphal,static=zlib,static=ippiw,static=ippicv,stdc++,dl,m,pthread,rt"
export OPENCV_DISABLE_PROBES="pkg_config,cmake,vcpkg_cmake,vcpkg"
unset _prefix _repo
