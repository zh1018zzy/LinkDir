# 为当前机器生成 .cargo/config.toml，让普通 PowerShell 也能 cargo test / cargo build。
# WinFsp 的 Rust 绑定会调用 clang 解析 Windows 头文件，必须能找到 MSVC 的 excpt.h 等文件。

$ErrorActionPreference = "Stop"

function Find-VsWhere {
    $candidates = @(
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe",
        "$env:ProgramFiles\Microsoft Visual Studio\Installer\vswhere.exe"
    )
    foreach ($path in $candidates) {
        if (Test-Path $path) { return $path }
    }
    throw "找不到 vswhere.exe，请先安装 Visual Studio Build Tools 的 C++ 工作负载。"
}

function Find-MsvcRoot {
    $vswhere = Find-VsWhere
    $install = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $install) {
        throw "找不到带 MSVC 的 Visual Studio / Build Tools。"
    }
    $msvcRoot = Join-Path $install "VC\Tools\MSVC"
    $latest = Get-ChildItem $msvcRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
    if (-not $latest) {
        throw "在 $msvcRoot 下找不到 MSVC 工具集。"
    }
    return $latest.FullName
}

function Find-WindowsSdk {
    $includeRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\Include"
    if (-not (Test-Path $includeRoot)) {
        throw "找不到 Windows SDK 头文件目录：$includeRoot"
    }
    $latest = Get-ChildItem $includeRoot -Directory |
        Where-Object { Test-Path (Join-Path $_.FullName "um\windows.h") } |
        Sort-Object Name -Descending |
        Select-Object -First 1
    if (-not $latest) {
        throw "找不到可用的 Windows SDK 版本。"
    }
    return $latest.Name
}

function Find-LibClang {
    $candidates = @(
        "$env:LIBCLANG_PATH",
        "C:\Program Files\LLVM\bin",
        "C:\Program Files (x86)\LLVM\bin"
    )
    foreach ($dir in $candidates) {
        if ($dir -and (Test-Path (Join-Path $dir "libclang.dll"))) {
            return $dir
        }
    }
    throw "找不到 libclang.dll，请安装 LLVM，或先设置 LIBCLANG_PATH。"
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$msvc = Find-MsvcRoot
$sdkVer = Find-WindowsSdk
$sdk = "${env:ProgramFiles(x86)}\Windows Kits\10"
$libclang = Find-LibClang

$include = @(
    "$msvc\include",
    "$sdk\Include\$sdkVer\ucrt",
    "$sdk\Include\$sdkVer\shared",
    "$sdk\Include\$sdkVer\um",
    "$sdk\Include\$sdkVer\winrt"
) -join ";"

$lib = @(
    "$msvc\lib\x64",
    "$sdk\Lib\$sdkVer\ucrt\x64",
    "$sdk\Lib\$sdkVer\um\x64"
) -join ";"

$cargoDir = Join-Path $repoRoot ".cargo"
New-Item -ItemType Directory -Path $cargoDir -Force | Out-Null
$configPath = Join-Path $cargoDir "config.toml"

$libclangToml = $libclang.Replace("\", "\\")
$includeToml = $include.Replace("\", "\\")
$libToml = $lib.Replace("\", "\\")

@"
# 由 scripts/setup-windows.ps1 根据本机 Visual Studio / SDK / LLVM 自动生成。
# 换机器或升级工具链后请重新运行该脚本。

[env]
LIBCLANG_PATH = { value = "$libclangToml", force = false }
INCLUDE = { value = "$includeToml", force = false }
LIB = { value = "$libToml", force = false }
"@ | Set-Content -Path $configPath -Encoding utf8

Write-Host "已写入 $configPath"
Write-Host "MSVC: $msvc"
Write-Host "Windows SDK: $sdkVer"
Write-Host "libclang: $libclang"
Write-Host "现在可以在项目根目录直接执行: cargo test --workspace"