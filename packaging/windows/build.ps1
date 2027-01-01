# Builds the Windows release of flatstitch (TZ §5):
#   target/windows/flatstitch-<version>-windows-x64.zip   portable (W-5)
#   target/windows/flatstitch-<version>-x64.msi           installer (W-4)
# Needs: MSVC environment, Rust (x86_64-pc-windows-msvc), the static
# OpenCV from build-opencv.ps1, and for the .msi the WiX 5 tool
# (`dotnet tool install --global wix` + `wix extension add -g WixToolset.UI.wixext`).
#
#   pwsh packaging/windows/build.ps1 [-OpenCV <prefix>] [-NoMsi]
param(
    [string]$OpenCV = "",
    [switch]$NoMsi
)
$ErrorActionPreference = "Stop"
$Repo = (Resolve-Path "$PSScriptRoot/../..").Path
if (-not $OpenCV) { $OpenCV = Join-Path $Repo ".opencv/opencv-5.0.0-static-msvc" }
. (Join-Path $PSScriptRoot "opencv-env.ps1") -OpenCV $OpenCV

Push-Location $Repo
try {
    cargo build --release --locked -p flatstitch-cli -p flatstitch-launcher -p flatstitch-ui
    if ($LASTEXITCODE) { throw "cargo build failed" }
    $crateVersion = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
} finally {
    Pop-Location
}
# MSI versions are numeric: 2.0.0-alpha.1 -> 2.0.0
$msiVersion = ($crateVersion -split '-')[0]

$out = Join-Path $Repo "target/windows"
$dist = Join-Path $out "flatstitch"
Remove-Item -Recurse -Force $dist -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $dist, (Join-Path $dist "licenses") | Out-Null
$bin = Join-Path $Repo "target/release"
Copy-Item "$bin/flatstitch.exe", "$bin/flatstitch-gui.exe", "$bin/flatstitch-ui.exe" $dist
Copy-Item (Join-Path $Repo "LICENSE") (Join-Path $dist "LICENSE.txt")
Copy-Item (Join-Path $Repo "README.md"), (Join-Path $Repo "README.uk.md") $dist
$third = Join-Path $OpenCV "share/licenses"
if (Test-Path $third) {
    Get-ChildItem -Path $third -Recurse -File | Copy-Item -Destination (Join-Path $dist "licenses")
}
Push-Location $Repo
try {
    cargo tree -p flatstitch-cli -p flatstitch-launcher -p flatstitch-ui -e normal --locked `
        --target x86_64-pc-windows-msvc --prefix none --format "{p}: {l}" |
        ForEach-Object { $_ -replace ' \(\*\)', '' -replace ' \(proc-macro\)', '' } |
        Where-Object { $_ -notmatch '^flatstitch' } | Sort-Object -Unique |
        Set-Content -Encoding utf8 (Join-Path $dist "licenses/rust-crates.txt")
    # Fonts embedded by egui: their licenses travel with them.
    # Only Windows packages: macOS ones (objc2-io-kit, via sysinfo) carry
    # features "USB" and "usb", which ConvertFrom-Json refuses.
    $meta = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc |
        ConvertFrom-Json
    $fontPkg = $meta.packages | Where-Object { $_.name -eq "epaint_default_fonts" } | Select-Object -First 1
    if (-not $fontPkg) { throw "epaint_default_fonts not found" }
    $fonts = Join-Path (Split-Path $fontPkg.manifest_path) "fonts"
    New-Item -ItemType Directory -Force -Path (Join-Path $dist "licenses/egui-fonts") | Out-Null
    Copy-Item (Join-Path $fonts "*.txt") (Join-Path $dist "licenses/egui-fonts")
} finally {
    Pop-Location
}

$zip = Join-Path $out "flatstitch-$crateVersion-windows-x64.zip"
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path $dist -DestinationPath $zip
Write-Host "built $zip"

if (-not $NoMsi) {
    # The WixUI license page wants RTF.
    $text = (Get-Content (Join-Path $Repo "LICENSE") -Raw) -replace '\\', '\\' -replace '\{', '\{' -replace '\}', '\}'
    $rtf = "{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\fs18 " + ($text -replace "`r?`n", "\par ") + "}"
    $licenseRtf = Join-Path $out "License.rtf"
    Set-Content -Encoding ascii $licenseRtf $rtf
    $msi = Join-Path $out "flatstitch-$crateVersion-x64.msi"
    $wxs = Join-Path $PSScriptRoot "flatstitch.wxs"
    $icon = Join-Path $PSScriptRoot "flatstitch.ico"
    # Every -d value as one quoted argument: a bare `Icon=(Join-Path ...)`
    # is split by PowerShell into "Icon=" and the path.
    wix build $wxs -arch x64 -ext WixToolset.UI.wixext `
        -d "Version=$msiVersion" -d "Dist=$dist" -d "Icon=$icon" `
        -d "LicenseRtf=$licenseRtf" -d "Here=$PSScriptRoot" -o $msi
    if ($LASTEXITCODE) { throw "wix build failed" }
    Write-Host "built $msi"
}
