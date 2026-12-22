# Builds Dota Skins Launcher with one command:
#   powershell -ExecutionPolicy Bypass -File build.ps1
# Pass -SkipTests to skip Rust/C++/JS checks during fast local rebuilds.
# Result: the dist\ folder with the launcher and changer.dll.

param(
    [switch]$SkipTests
)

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

New-Item -ItemType Directory -Force target | Out-Null

if (-not $SkipTests) {
    Write-Host "1/4 Запускаю тесты..." -ForegroundColor Cyan
    cargo test --locked
    if ($LASTEXITCODE -ne 0) { exit 1 }

    & g++ -std=c++20 -O2 -DNDEBUG -Wall -Wextra -Wno-unused-parameter -static -Inative/src `
        native/tests/hook_decoder_test.cpp native/src/common.cpp native/src/hook.cpp native/src/log_thunks.cpp `
        -o target/hook_decoder_test.exe -lpsapi
    if ($LASTEXITCODE -ne 0) { exit 1 }
    .\target\hook_decoder_test.exe
    if ($LASTEXITCODE -ne 0) { exit 1 }

    & g++ -std=c++20 -O2 -Wall -Wextra -Wno-unused-parameter -static -Inative/src `
        native/tests/native_unit_test.cpp native/src/common.cpp native/src/gc_proto.cpp native/src/pe_scan.cpp native/src/config.cpp native/src/config_state.cpp `
        -o target/native_unit_test.exe -lpsapi
    if ($LASTEXITCODE -ne 0) { exit 1 }
    .\target\native_unit_test.exe
    if ($LASTEXITCODE -ne 0) { exit 1 }

    if (Get-Command node -ErrorAction SilentlyContinue) {
        node --check native/panorama_ui.js
        if ($LASTEXITCODE -ne 0) { exit 1 }
        node native/tests/panorama_ui_test.js
        if ($LASTEXITCODE -ne 0) { exit 1 }
    }
}

Write-Host "2/4 Собираю лаунчер..." -ForegroundColor Cyan
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "3/4 Собираю changer.dll..." -ForegroundColor Cyan
$resObj = "target\changer_res.o"
$dllOut = "target\changer.dll"
windres native\changer.rc -O coff -o $resObj
if ($LASTEXITCODE -ne 0) { exit 1 }

$cppFiles = @(
    "native/src/ability_icons.cpp"
    "native/src/attack_fx.cpp"
    "native/src/common.cpp"
    "native/src/config.cpp"
    "native/src/config_state.cpp"
    "native/src/cosmetic_picker.cpp"
    "native/src/dllmain.cpp"
    "native/src/gameplay.cpp"
    "native/src/gc_firewall.cpp"
    "native/src/gc_proto.cpp"
    "native/src/hook.cpp"
    "native/src/inventory.cpp"
    "native/src/inventory_resolve.cpp"
    "native/src/item_hosts.cpp"
    "native/src/live_models.cpp"
    "native/src/loadout.cpp"
    "native/src/log_thunks.cpp"
    "native/src/map_visuals.cpp"
    "native/src/panorama.cpp"
    "native/src/particles.cpp"
    "native/src/pe_scan.cpp"
    "native/src/resources.cpp"
    "native/src/schema_scan.cpp"
    "native/src/taunts.cpp"
)
& g++ -std=c++20 -O2 -s -Wall -Wextra -Wno-unused-parameter -shared -static "-Wl,--exclude-all-symbols" -Inative/src -o $dllOut @cppFiles $resObj -lpsapi
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "4/4 Складываю всё в dist\..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force dist | Out-Null
try {
    Copy-Item target\release\dota-skins-launcher.exe dist\ -Force
    Copy-Item $dllOut dist\ -Force
} catch {
    Write-Host "Не удалось обновить dist: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host "Закройте лаунчер, если он запущен, и повторите сборку."
    exit 1
}

Write-Host ""
Write-Host "Готово: dist\dota-skins-launcher.exe" -ForegroundColor Green
Write-Host "При первом запуске лаунчер сам скачает каталог предметов."
