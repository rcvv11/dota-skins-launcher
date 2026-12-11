# Builds Dota Skins Launcher with one command:
#   powershell -ExecutionPolicy Bypass -File build.ps1
# Result: the dist\ folder with the launcher and changer.dll.

$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

function Need($cmd, $hint) {
    if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
        Write-Host "Не найдено: $cmd" -ForegroundColor Red
        Write-Host $hint
        exit 1
    }
}

Need "cargo" "Установите Rust: https://rustup.rs (при установке выберите вариант по умолчанию), затем выполните:`n  rustup default stable-x86_64-pc-windows-gnu"
Need "g++" "Установите компилятор C++ MinGW-w64: скачайте w64devkit (https://github.com/skeeto/w64devkit/releases),`nраспакуйте и добавьте его папку bin в переменную PATH."
Need "windres" "Установите MinGW-w64 binutils (windres) и добавьте папку bin в переменную PATH."

Write-Host "1/3 Собираю лаунчер..." -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "2/3 Собираю changer.dll..." -ForegroundColor Cyan
$resObj = "target\changer_res.o"
New-Item -ItemType Directory -Force target | Out-Null
windres native\changer.rc -O coff -o $resObj
if ($LASTEXITCODE -ne 0) { exit 1 }
$cppFiles = Get-ChildItem -Path native\src -Filter *.cpp | Sort-Object Name | ForEach-Object { $_.FullName }
& g++ -std=c++20 -O2 -Wall -Wextra -Wno-unused-parameter -shared -static -Inative/src -o native\changer.dll @cppFiles $resObj -lpsapi
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "3/3 Складываю всё в dist\..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force dist | Out-Null
try {
    Copy-Item target\release\dota-skins-launcher.exe dist\ -Force
    Copy-Item native\changer.dll dist\ -Force
} catch {
    Write-Host "Не удалось обновить dist: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host "Закройте лаунчер, если он запущен, и повторите сборку."
    exit 1
}

Write-Host ""
Write-Host "Готово: dist\dota-skins-launcher.exe" -ForegroundColor Green
Write-Host "При первом запуске лаунчер сам скачает каталог предметов."
