# 一键编译 G-Lite Release 单文件版
$ErrorActionPreference = "Stop"

$rustBin = (Get-ChildItem "C:\Program Files\Rust*" -Directory | Where-Object { Test-Path "$($_.FullName)\bin\cargo.exe" } | Select-Object -First 1).FullName + "\bin"
$mingwBin = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*" -Directory | Select-Object -First 1).FullName + "\mingw64\bin"

if (-not (Test-Path $rustBin)) { throw "未找到 Rust 安装目录" }
if (Test-Path $mingwBin) {
    $env:PATH = "$rustBin;$mingwBin;$env:PATH"
} else {
    $env:PATH = "$rustBin;$env:PATH"
}

Push-Location $PSScriptRoot
try {
    cargo build --release
    $cargoToml = Get-Content (Join-Path $PSScriptRoot "Cargo.toml") -Raw
    $ver = if ($cargoToml -match 'version\s*=\s*"([^"]+)"') { $Matches[1] } else { "0.0.0" }
    $exe = Join-Path $PSScriptRoot "target\release\g-lite.exe"
    $verExe = Join-Path $PSScriptRoot "target\release\g-lite-v$ver.exe"
    Copy-Item $exe $verExe -Force
    $sizeMb = [math]::Round((Get-Item $exe).Length / 1MB, 2)
    Write-Host "`n编译成功 (v$ver): $exe ($sizeMb MB)" -ForegroundColor Green
    Write-Host "带版本号副本:     $verExe" -ForegroundColor Cyan
} finally {
    Pop-Location
}
