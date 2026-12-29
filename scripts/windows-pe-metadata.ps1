# 读取 Windows 可执行文件的产品名和版本，供签名前核对。
param(
  [Parameter(Mandatory = $true)]
  [string]$Path
)

$ErrorActionPreference = "Stop"
if (-not (Test-Path -LiteralPath $Path)) {
  throw "missing file: $Path"
}

$info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo((Resolve-Path -LiteralPath $Path))
[pscustomobject]@{
  Path           = $Path
  ProductName    = $info.ProductName
  ProductVersion = $info.ProductVersion
  FileVersion    = $info.FileVersion
  OriginalFilename = $info.OriginalFilename
}
