#!/usr/bin/env bash
# Build a minimal static OpenCV for flatstitch (Linux; also usable in CI).
#
# Only the modules the core uses are built: core, imgproc, imgcodecs,
# flann, features (SIFT/ORB). PNG/JPEG/TIFF/zlib are compiled in, so the
# resulting binaries need no libopencv* packages at run time.
#
# Usage: packaging/opencv/build-opencv.sh [prefix]
#   prefix defaults to $FLATSTITCH_OPENCV_PREFIX or <repo>/.opencv/opencv-<version>-static,
#   which .cargo/config.toml points the `opencv` crate at, so a plain
#   `cargo build` works afterwards. For another prefix: source packaging/opencv/env.sh
set -euo pipefail

VERSION="${OPENCV_VERSION:-5.0.0}"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PREFIX="${1:-${FLATSTITCH_OPENCV_PREFIX:-$REPO/.opencv/opencv-$VERSION-static}}"
WORK="${OPENCV_WORK_DIR:-$HOME/.cache/flatstitch/opencv-build-$VERSION}"
JOBS="${JOBS:-$(nproc)}"

mkdir -p "$WORK"
cd "$WORK"
if [ ! -d "opencv-$VERSION" ]; then
    curl --proto '=https' --tlsv1.2 -fsSL -o "opencv-$VERSION.tar.gz" \
        "https://github.com/opencv/opencv/archive/refs/tags/$VERSION.tar.gz"
    tar xzf "opencv-$VERSION.tar.gz"
fi

cmake -S "opencv-$VERSION" -B build -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DBUILD_SHARED_LIBS=OFF \
    -DBUILD_LIST=core,imgproc,imgcodecs,flann,features \
    -DBUILD_TESTS=OFF -DBUILD_PERF_TESTS=OFF -DBUILD_EXAMPLES=OFF \
    -DBUILD_DOCS=OFF -DBUILD_opencv_apps=OFF -DBUILD_JAVA=OFF \
    -DBUILD_opencv_python3=OFF -DBUILD_opencv_python_bindings_generator=OFF \
    -DBUILD_ZLIB=ON -DBUILD_PNG=ON -DBUILD_JPEG=ON -DBUILD_TIFF=ON \
    -DWITH_PNG=ON -DWITH_JPEG=ON -DWITH_TIFF=ON \
    -DWITH_WEBP=OFF -DWITH_OPENEXR=OFF -DWITH_OPENJPEG=OFF -DWITH_JASPER=OFF \
    -DWITH_AVIF=OFF -DWITH_IMGCODEC_HDR=OFF -DWITH_IMGCODEC_PFM=OFF \
    -DWITH_IMGCODEC_PXM=OFF -DWITH_IMGCODEC_SUNRASTER=OFF -DWITH_IMGCODEC_GIF=OFF \
    -DWITH_GTK=OFF -DWITH_QT=OFF -DWITH_WIN32UI=OFF -DWITH_FFMPEG=OFF \
    -DWITH_GSTREAMER=OFF -DWITH_V4L=OFF -DWITH_1394=OFF -DWITH_OPENCL=OFF \
    -DWITH_VA=OFF -DWITH_VA_INTEL=OFF -DWITH_CUDA=OFF -DWITH_EIGEN=OFF \
    -DWITH_LAPACK=OFF -DWITH_PROTOBUF=OFF -DWITH_ITT=OFF -DWITH_TBB=OFF \
    -DWITH_OPENMP=OFF -DWITH_PTHREADS_PF=ON -DWITH_IPP=ON \
    -DOPENCV_GENERATE_PKGCONFIG=ON
cmake --build build -j "$JOBS"
cmake --install build
# One folder for all archives keeps the link configuration simple.
cp "$PREFIX"/lib/opencv5/3rdparty/*.a "$PREFIX/lib/"

echo "OpenCV $VERSION installed to $PREFIX"
