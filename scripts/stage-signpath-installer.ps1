# 收集待签的 NSIS 安装包。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$nsis = Join-Path $target "release\bundle\nsis"
$stage = Join-Path $root "signpath-unsigned-installer"
$version = (Select-String -Path (Join-Path $root "Cargo.toml") -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value

$installers = @(Get-ChildItem -Path $nsis -File -Filter "*-setup.exe")
if ($installers.Count -ne 1) {
  throw "expected one NSIS installer in $nsis, found $($installers.Count)"
}

if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item $installers[0].FullName (Join-Path $stage $installers[0].Name)
& "$PSScriptRoot\assert-windows-pe-metadata.ps1" -Path (Join-Path $stage $installers[0].Name) -ProductName "Lount" -Version $version
Write-Host "staged installer $($installers[0].Name)"
