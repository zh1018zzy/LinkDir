# 收集待签的 Windows 程序，打成 SignPath 需要的 zip。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$release = Join-Path $target "release"
$stage = Join-Path $root "signpath-unsigned-binaries"
$version = (Select-String -Path (Join-Path $root "Cargo.toml") -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value

if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null

$desktop = Join-Path $release "lount-desktop.exe"
$cli = Join-Path $release "lount.exe"
Copy-Item $desktop (Join-Path $stage "lount-desktop.exe")
Copy-Item $cli (Join-Path $stage "lount.exe")

& "$PSScriptRoot\assert-windows-pe-metadata.ps1" -Path (Join-Path $stage "lount-desktop.exe") -ProductName "Lount" -Version $version
& "$PSScriptRoot\assert-windows-pe-metadata.ps1" -Path (Join-Path $stage "lount.exe") -ProductName "Lount" -Version $version

Write-Host "staged Windows binaries for SignPath in $stage"
