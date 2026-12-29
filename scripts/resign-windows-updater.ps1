# Authenticode 签名会改安装包字节，必须重新生成 Tauri 更新签名。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$nsis = Join-Path $target "release\bundle\nsis"
$version = (Select-String -Path (Join-Path $root "Cargo.toml") -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value

if ([string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY)) {
  throw "TAURI_SIGNING_PRIVATE_KEY is required to refresh the updater signature"
}

$installers = @(Get-ChildItem -Path $nsis -File -Filter "*-setup.exe")
if ($installers.Count -ne 1) {
  throw "expected one NSIS installer in $nsis, found $($installers.Count)"
}

Push-Location (Join-Path $root "apps\desktop")
try {
  npx tauri signer sign $installers[0].FullName --app-version $version
  if ($LASTEXITCODE -ne 0) {
    throw "tauri signer sign failed"
  }
} finally {
  Pop-Location
}

$sig = "$($installers[0].FullName).sig"
if (-not (Test-Path -LiteralPath $sig)) {
  throw "missing updater signature: $sig"
}
Write-Host "refreshed updater signature $sig"
