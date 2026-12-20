# Builds the same minimal static OpenCV as packaging/opencv/build-opencv.sh,
# with MSVC, for the Windows build (W-3). Run from a "Developer PowerShell
# for VS" (or after ilammy/msvc-dev-cmd in CI) with CMake and Ninja on PATH.
#
#   pwsh packaging/windows/build-opencv.ps1 [-Prefix <dir>]
#
# The static C runtime (/MT) matches `+crt-static` in .cargo/config.toml,
# so the final .exe files need no Visual C++ redistributable.
param(
    [string]$Version = $(if ($env:OPENCV_VERSION) { $env:OPENCV_VERSION } else { "5.0.0" }),
    [string]$Prefix = "",
    [string]$WorkDir = ""
)
$ErrorActionPreference = "Stop"
$Repo = (Resolve-Path "$PSScriptRoot/../..").Path
if (-not $Prefix) { $Prefix = Join-Path $Repo ".opencv/opencv-$Version-static-msvc" }
if (-not $WorkDir) { $WorkDir = Join-Path $env:LOCALAPPDATA "flatstitch/opencv-build-$Version" }

New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
Push-Location $WorkDir
try {
    if (-not (Test-Path "opencv-$Version")) {
        Invoke-WebRequest -Uri "https://github.com/opencv/opencv/archive/refs/tags/$Version.zip" `
            -OutFile "opencv-$Version.zip"
        Expand-Archive "opencv-$Version.zip" -DestinationPath .
    }
    $flags = @(
        "-DCMAKE_BUILD_TYPE=Release",
        "-DCMAKE_INSTALL_PREFIX=$Prefix",
        "-DBUILD_SHARED_LIBS=OFF",
        "-DBUILD_WITH_STATIC_CRT=ON",
        "-DBUILD_LIST=core,imgproc,imgcodecs,flann,features",
        "-DBUILD_TESTS=OFF", "-DBUILD_PERF_TESTS=OFF", "-DBUILD_EXAMPLES=OFF",
        "-DBUILD_DOCS=OFF", "-DBUILD_opencv_apps=OFF", "-DBUILD_JAVA=OFF",
        "-DBUILD_opencv_python3=OFF", "-DBUILD_opencv_python_bindings_generator=OFF",
        "-DBUILD_ZLIB=ON", "-DBUILD_PNG=ON", "-DBUILD_JPEG=ON", "-DBUILD_TIFF=ON",
        "-DWITH_PNG=ON", "-DWITH_JPEG=ON", "-DWITH_TIFF=ON",
        "-DWITH_WEBP=OFF", "-DWITH_OPENEXR=OFF", "-DWITH_OPENJPEG=OFF", "-DWITH_JASPER=OFF",
        "-DWITH_AVIF=OFF", "-DWITH_IMGCODEC_HDR=OFF", "-DWITH_IMGCODEC_PFM=OFF",
        "-DWITH_IMGCODEC_PXM=OFF", "-DWITH_IMGCODEC_SUNRASTER=OFF", "-DWITH_IMGCODEC_GIF=OFF",
        "-DWITH_WIN32UI=OFF", "-DWITH_FFMPEG=OFF", "-DWITH_MSMF=OFF", "-DWITH_DSHOW=OFF",
        "-DWITH_DIRECTX=OFF", "-DWITH_OPENCL=OFF", "-DWITH_CUDA=OFF", "-DWITH_EIGEN=OFF",
        "-DWITH_LAPACK=OFF", "-DWITH_PROTOBUF=OFF", "-DWITH_ITT=OFF", "-DWITH_TBB=OFF",
        "-DWITH_OPENMP=OFF", "-DWITH_IPP=ON"
    )
    cmake -S "opencv-$Version" -B build -G Ninja @flags
    if ($LASTEXITCODE) { throw "cmake configure failed" }
    cmake --build build
    if ($LASTEXITCODE) { throw "cmake build failed" }
    cmake --install build
    if ($LASTEXITCODE) { throw "cmake install failed" }
} finally {
    Pop-Location
}

# Gather every static library into one folder, as on Linux.
$lib = Join-Path $Prefix "lib"
New-Item -ItemType Directory -Force -Path $lib | Out-Null
Get-ChildItem -Path $Prefix -Recurse -Filter *.lib |
    Where-Object { $_.DirectoryName -ne $lib } |
    Copy-Item -Destination $lib -Force
Write-Host "OpenCV $Version installed to $Prefix"
