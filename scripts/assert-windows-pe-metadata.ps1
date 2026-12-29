# SignPath 会核对产品名和版本。这里在提交签名前先失败，避免空等审批。
param(
  [Parameter(Mandatory = $true)]
  [string]$Path,
  [Parameter(Mandatory = $true)]
  [string]$ProductName,
  [Parameter(Mandatory = $true)]
  [string]$Version
)

$ErrorActionPreference = "Stop"
$meta = & "$PSScriptRoot\windows-pe-metadata.ps1" -Path $Path
$productVersion = [string]$meta.ProductVersion
$fileVersion = [string]$meta.FileVersion

if ($meta.ProductName -ne $ProductName) {
  throw "$Path product name is '$($meta.ProductName)', expected '$ProductName'"
}

function Test-VersionPrefix([string]$actual, [string]$expected) {
  if ([string]::IsNullOrWhiteSpace($actual)) { return $false }
  return $actual -eq $expected -or $actual.StartsWith("$expected.")
}

if (-not (Test-VersionPrefix $productVersion $Version) -and -not (Test-VersionPrefix $fileVersion $Version)) {
  throw "$Path version is product='$productVersion' file='$fileVersion', expected '$Version'"
}

Write-Host "$Path metadata ok: $($meta.ProductName) $productVersion"
