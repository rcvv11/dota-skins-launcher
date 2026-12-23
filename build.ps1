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
Need "objcopy" "Установите MinGW-w64 binutils (objcopy) и добавьте папку bin в переменную PATH."

New-Item -ItemType Directory -Force target | Out-Null

if (-not $SkipTests) {
    Write-Host "1/4 Запускаю тесты..." -ForegroundColor Cyan
    cargo test --locked
    if ($LASTEXITCODE -ne 0) { exit 1 }

    & g++ -std=c++20 -O2 -DNDEBUG -Wall -Wextra -Wno-unused-parameter -static -Inative/src `
        native/tests/hook_decoder_test.cpp native/src/common.cpp native/src/obfuscate.cpp native/src/hook.cpp native/src/log_thunks.cpp `
        -o target/hook_decoder_test.exe -lpsapi
    if ($LASTEXITCODE -ne 0) { exit 1 }
    .\target\hook_decoder_test.exe
    if ($LASTEXITCODE -ne 0) { exit 1 }

    & g++ -std=c++20 -O2 -Wall -Wextra -Wno-unused-parameter -static -Inative/src `
        native/tests/native_unit_test.cpp native/src/common.cpp native/src/obfuscate.cpp native/src/gc_proto.cpp native/src/pe_scan.cpp native/src/config.cpp native/src/config_state.cpp `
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

# Per-build secrets: visible identifiers, script names, resource prefix, IPC
# prefix, string-obfuscation salt and the panorama resource envelope key all
# change between builds. Tests compile without -Itarget and use the fallbacks
# in common.h; only the shipped DLL consumes this header.
$rn = [System.Security.Cryptography.RandomNumberGenerator]::Create()
$rb = New-Object byte[] 40
$rn.GetBytes($rb)
function Get-RandLetters([byte[]]$bytes, [int]$offset, [int]$count) {
    return -join ($bytes[$offset..($offset + $count - 1)] | ForEach-Object { [char](97 + ($_ % 26)) })
}
function Get-RandHex([byte[]]$bytes, [int]$offset, [int]$count) {
    return -join ($bytes[$offset..($offset + $count - 1)] | ForEach-Object { $_.ToString("x2") })
}
$uiPfx = Get-RandLetters $rb 0 4
$ipcPfx = (Get-RandLetters $rb 4 3) + "_"
$resPfx = (Get-RandLetters $rb 7 6) + "/"
$obfSalt = Get-RandHex $rb 13 4
[uint32]$resSeed = [BitConverter]::ToUInt32($rb, 17)
if ($resSeed -eq 0) { $resSeed = 2654435769 }
$resMagic = @($rb[21], $rb[22], $rb[23], $rb[24])
$secret = @"
#pragma once
#define UI_JS_PFX "$uiPfx"
#define UI_SCRIPT_PFX "$uiPfx"
#define UI_IPC_PFX "$ipcPfx"
#define UI_RES_PFX "$resPfx"
#define OBF_LIT_SALT 0x$($obfSalt)u
#define RES_MAGIC_0 0x$('{0:X2}' -f $resMagic[0])
#define RES_MAGIC_1 0x$('{0:X2}' -f $resMagic[1])
#define RES_MAGIC_2 0x$('{0:X2}' -f $resMagic[2])
#define RES_MAGIC_3 0x$('{0:X2}' -f $resMagic[3])
#define RES_XOR_SEED 0x$('{0:X8}' -f $resSeed)u
"@
[System.IO.File]::WriteAllText((Join-Path $PSScriptRoot "target\build_secret.h"), $secret, [System.Text.Encoding]::ASCII)

$jsText = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot "native\panorama_ui.js"), [System.Text.Encoding]::UTF8)
$loPfx = "_$uiPfx"
$jsText = [regex]::Replace($jsText, '(?<![A-Za-z0-9_])__DSL\b', "__$uiPfx")
$jsText = [regex]::Replace($jsText, '(?<![A-Za-z0-9_])DSL(?=[A-Za-z0-9_])', $uiPfx)
$jsText = [regex]::Replace($jsText, '(?<![A-Za-z0-9_])dsl(?=[A-Za-z0-9_])', $loPfx)
$jsPlain = [System.Text.Encoding]::UTF8.GetBytes($jsText)
[System.IO.File]::WriteAllText((Join-Path $PSScriptRoot "target\panorama_ui.randomized.js"), $jsText, [System.Text.Encoding]::UTF8)
if (Get-Command node -ErrorAction SilentlyContinue) {
    node --check (Join-Path $PSScriptRoot "target\panorama_ui.randomized.js")
    if ($LASTEXITCODE -ne 0) { exit 1 }
}
$protected = New-Object System.Collections.Generic.List[byte]
$protected.AddRange([byte[]]$resMagic)
$protected.AddRange([BitConverter]::GetBytes([uint32]$jsPlain.Length))
[uint64]$jsState = [uint64]$resSeed
foreach ($b in $jsPlain) {
    $jsState = $jsState -bxor (($jsState -shl 13) -band 4294967295)
    $jsState = $jsState -bxor ($jsState -shr 17)
    $jsState = $jsState -bxor (($jsState -shl 5) -band 4294967295)
    $jsState = $jsState -band 4294967295
    $protected.Add([byte]([int]$b -bxor [int]($jsState -band 0xFF)))
}
[System.IO.File]::WriteAllBytes((Join-Path $PSScriptRoot "target\panorama_ui.protected.bin"), $protected.ToArray())
windres native\changer.rc -I target -O coff -o $resObj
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
    "native/src/lib_shims.cpp"
    "native/src/live_models.cpp"
    "native/src/loadout.cpp"
    "native/src/log_thunks.cpp"
    "native/src/map_visuals.cpp"
    "native/src/obfuscate.cpp"
    "native/src/panorama.cpp"
    "native/src/particles.cpp"
    "native/src/pe_scan.cpp"
    "native/src/resources.cpp"
    "native/src/schema_scan.cpp"
    "native/src/taunts.cpp"
)
$gxxExe = (Get-Command g++).Source
$gxxRoot = Split-Path (Split-Path $gxxExe -Parent) -Parent
$triplet = (& g++ -dumpmachine).Trim()
$printedCrt = (& g++ -print-file-name=dllcrt2.o).Trim()
$dllCrt = @(
    $printedCrt
    (Join-Path $gxxRoot "$triplet\lib\dllcrt2.o")
    (Join-Path $gxxRoot "lib\dllcrt2.o")
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $dllCrt) {
    Write-Host "Не найден dllcrt2.o в установке MinGW-w64." -ForegroundColor Red
    exit 1
}

# -nostartfiles + explicit dllcrt2.o drops crtbegin/crtend frame registration,
# which otherwise imports LoadLibraryA/FreeLibrary for libgcc_s.
& g++ -std=c++20 -O2 -s -Wall -Wextra -Wno-unused-parameter -shared -static -fno-exceptions -fno-rtti `
    -ffunction-sections -fdata-sections `
    -nostartfiles "-Wl,-e,DllMainCRTStartup" "-Wl,--exclude-all-symbols" "-Wl,--gc-sections" `
    -Inative/src -Itarget -o $dllOut $dllCrt @cppFiles $resObj -lpsapi
if ($LASTEXITCODE -ne 0) { exit 1 }

# The manual mapper never uses the PE TLS directory; strip the empty .tls
# section and zero its data-directory entry so the on-disk DLL carries no
# loader/TLS scaffolding either.
$dllFull = Join-Path $PSScriptRoot $dllOut
$dllNoTls = "$dllFull.notls"
& objcopy --remove-section .tls $dllFull $dllNoTls
if ($LASTEXITCODE -ne 0) { exit 1 }
Move-Item -Force $dllNoTls $dllFull
$dllBytes = [System.IO.File]::ReadAllBytes($dllFull)
$peOff = [BitConverter]::ToInt32($dllBytes, 0x3C)
$optOff = $peOff + 24
$tlsDirOff = $optOff + 112 + 9 * 8
if ($tlsDirOff + 8 -le $dllBytes.Length) {
    for ($i = 0; $i -lt 8; $i++) { $dllBytes[$tlsDirOff + $i] = 0 }
    [System.IO.File]::WriteAllBytes($dllFull, $dllBytes)
}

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
