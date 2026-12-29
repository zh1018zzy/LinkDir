# 用已签名安装包替换构建产物，并确认里面装的是已签名桌面程序。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$nsis = Join-Path $target "release\bundle\nsis"
$signed = Join-Path $root "signpath-signed-installer"
$desktop = Join-Path $target "release\lount-desktop.exe"

$signedInstallers = @(Get-ChildItem -Path $signed -Recurse -File -Filter "*-setup.exe")
if ($signedInstallers.Count -ne 1) {
  throw "expected one signed installer, found $($signedInstallers.Count)"
}
$original = @(Get-ChildItem -Path $nsis -File -Filter "*-setup.exe")
if ($original.Count -ne 1) {
  throw "expected one built installer, found $($original.Count)"
}
if ($signedInstallers[0].Name -ne $original[0].Name) {
  throw "signed installer name '$($signedInstallers[0].Name)' does not match '$($original[0].Name)'"
}

Copy-Item -LiteralPath $signedInstallers[0].FullName -Destination $original[0].FullName -Force
Get-ChildItem -Path $nsis -File -Filter "*.sig" | Remove-Item -Force

$auth = Get-AuthenticodeSignature -FilePath $original[0].FullName
if ($auth.Status -ne "Valid") {
  throw "installer Authenticode status is $($auth.Status)"
}

$sevenZip = @(
  "${env:ProgramFiles}\7-Zip\7z.exe",
  "${env:ProgramFiles(x86)}\7-Zip\7z.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $sevenZip) {
  $fromPath = Get-Command 7z -ErrorAction SilentlyContinue
  if ($fromPath) { $sevenZip = $fromPath.Source }
}

if ($sevenZip) {
  $tempRoot = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
  $extract = Join-Path $tempRoot "lount-installer-check"
  if (Test-Path $extract) { Remove-Item $extract -Recurse -Force }
  New-Item -ItemType Directory -Path $extract | Out-Null
  & $sevenZip e $original[0].FullName "-o$extract" "lount-desktop.exe" -r -y | Out-Null
  $inside = Join-Path $extract "lount-desktop.exe"
  if (-not (Test-Path $inside)) {
    throw "could not extract lount-desktop.exe from installer"
  }
  $insideHash = (Get-FileHash -Algorithm SHA256 $inside).Hash
  $signedHash = (Get-FileHash -Algorithm SHA256 $desktop).Hash
  if ($insideHash -ne $signedHash) {
    throw "installer does not contain the signed lount-desktop.exe"
  }
  Write-Host "installer contains the signed desktop binary"
} else {
  Write-Host "7-Zip not found; skipped installer payload check"
}

Write-Host "applied signed installer $($original[0].Name)"
