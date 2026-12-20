# Points the `opencv` crate at the static MSVC build of OpenCV. Dot-source
# it (`. packaging/windows/opencv-env.ps1`) before cargo; in GitHub Actions
# it also exports the variables to the following steps.
param([string]$OpenCV = "")
$Repo = (Resolve-Path "$PSScriptRoot/../..").Path
if (-not $OpenCV) { $OpenCV = Join-Path $Repo ".opencv/opencv-5.0.0-static-msvc" }
$lib = Join-Path $OpenCV "lib"
if (-not (Test-Path $lib)) { throw "no OpenCV at $OpenCV (run packaging/windows/build-opencv.ps1)" }

# Library names carry the version (opencv_core500.lib), so they are read
# from the folder instead of listed.
$include = Get-ChildItem -Path (Join-Path $OpenCV "include") -Directory |
    Where-Object { Test-Path (Join-Path $_.FullName "opencv2") } | Select-Object -First 1
if (-not $include) { $include = Get-Item (Join-Path $OpenCV "include") }
$libs = Get-ChildItem -Path $lib -Filter *.lib | ForEach-Object { "static=" + $_.BaseName }
$vars = @{
    OPENCV_INCLUDE_PATHS  = $include.FullName
    OPENCV_LINK_PATHS     = $lib
    OPENCV_LINK_LIBS      = ($libs + @("ole32", "user32", "advapi32")) -join ","
    OPENCV_DISABLE_PROBES = "pkg_config,cmake,vcpkg_cmake,vcpkg"
}
foreach ($k in $vars.Keys) {
    Set-Item -Path "env:$k" -Value $vars[$k]
    if ($env:GITHUB_ENV) { Add-Content -Path $env:GITHUB_ENV -Value "$k=$($vars[$k])" }
}
Write-Host "OPENCV_LINK_LIBS=$($env:OPENCV_LINK_LIBS)"
