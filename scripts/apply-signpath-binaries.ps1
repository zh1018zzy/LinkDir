# 把 SignPath 签好的程序放回 target/release，供后续打包安装包。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$release = Join-Path $target "release"
$signed = Join-Path $root "signpath-signed-binaries"

function Find-Signed([string]$name) {
  $direct = Join-Path $signed $name
  if (Test-Path -LiteralPath $direct) { return $direct }
  $found = Get-ChildItem -Path $signed -Recurse -File -Filter $name | Select-Object -First 1
  if (-not $found) { throw "signed file not found: $name" }
  return $found.FullName
}

foreach ($name in @("lount-desktop.exe", "lount.exe")) {
  $src = Find-Signed $name
  $dest = Join-Path $release $name
  Copy-Item -LiteralPath $src -Destination $dest -Force
  $sig = Get-AuthenticodeSignature -FilePath $dest
  if ($sig.Status -ne "Valid") {
    throw "$name Authenticode status is $($sig.Status)"
  }
  Write-Host "applied signed $name ($($sig.SignerCertificate.Subject))"
}
