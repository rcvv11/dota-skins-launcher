<div align="center">

<img src="res/icon.png" width="96" alt="Dota Skins Launcher">

# Dota Skins Launcher

A launcher for local cosmetic customization in Dota 2  
with presets, 3D previews, and in-game customization.

**English** · [Русский](README.ru.md) · [Releases](https://github.com/rcvv11/dota-skins-launcher/releases/latest)

`Windows x64` · `Rust / C++` · `RU / EN` · `MIT`

<a href="https://discord.gg/c9rUBfFg4x"><img src="https://img.shields.io/badge/Discord-Join%20Server-5865F2?style=for-the-badge&logo=discord&logoColor=white" alt="Join Discord"></a>

</div>

---

<p align="center">
  <img src="res/screenshots/launcher.jpg" alt="Dota Skins Launcher — Heroes UI" width="100%">
</p>

| In-game Arcana & Ethereal Gem | Ethereal Gem Picker | Prismatic Gem Picker |
| :---: | :---: | :---: |
| ![In-game Arcana & Ethereal Gem](res/screenshots/wardrobe.jpg) | ![Ethereal Gem Picker](res/screenshots/gems.jpg) | ![Prismatic Gem Picker](res/screenshots/prismatic.jpg) |

## Features

- **Hero Cosmetics** — individual items, sets, Arcanas, Personas, Automata, styles, bodygroups, and ability effects.
- **Gems** — Prismatic, Ethereal (with custom colors), and Kinetic gems in the launcher and in-game.
- **Map Cosmetics** — couriers, wards, creeps, towers, emblems, weather and river effects, terrains, and HUDs.
- **3D Preview** — native Source 2 model, material, and particle loading directly from Dota 2.
- **Presets & Custom Files** — save/import/export loadouts, search and filter items, or attach your own VPK/files.
- **In-Game Interface** — switch items, styles, and gems without leaving the game (In-Memory mode).
- **Taunts** — local playback without cooldowns (In-Memory mode).
- **Patch Watcher & Update Impact** — detects Dota 2 updates via `steam.inf`, auto-repairs mounts/signatures after patches, checks Steam update state before launch, and flags custom mods whose stock `pak01_dir.vpk` files changed (CRC32).

All changes are visible only in your game client and do not affect your Steam inventory.

## Quick Start

1. Download and extract the [latest release](https://github.com/rcvv11/dota-skins-launcher/releases/latest) or [build from source](#build-from-source).
2. Run `dota-skins-launcher.exe` (first run lets you choose between **File mode (VPK)** and **In-Memory (DLL)**).
3. Wait for the item catalog to download automatically.
4. Verify the Dota 2 installation path in **Settings**.
5. Select your cosmetics and click **Apply** / **Launch Dota 2**.

Keep the launcher running to use the in-game interface in In-Memory mode.

## Operating Modes

| Mode | Description |
| :--- | :--- |
| **Files / VPK** | Builds overrides into `game/dota_<lang>/pakNN_dir.vpk` without DLL injection or `gameinfo.gi` edits, with a quick `.off` toggle (optional `gameinfo.gi` folder mount is also available for loose files). Patches `.vmdl_c` binaries natively for styles, bodygroups, ambient particles, empty-slot / `additional_wearable` mesh merging, activity modifiers, and online-safe `ASEQ` alignment. |
| **In-Memory (DLL)** | Swaps cosmetics directly in the running game via `changer.dll` with live in-game item/style/gem selection, Prismatic/Ethereal gems, terrains, HUD skins, and taunts. |

Both modes can update game configuration files (`autoexec.cfg`, GSI, `boot.vcfg`). To undo launcher changes, open **Settings** → **Revert everything** (and verify game file integrity in Steam if needed).

> [!WARNING]
> This project modifies game files and (in In-Memory mode) injects a DLL into `dota2.exe`.
> Using it may result in an account ban, including a VAC ban.
> Use at your own risk.

## Build from Source

### Requirements

- [Rust](https://rustup.rs)
- [MinGW-w64 / w64devkit](https://github.com/skeeto/w64devkit/releases) (`g++`, `windres`, `objcopy`)

Add the compiler to your `PATH` and run the following commands in PowerShell:

```powershell
rustup default stable-x86_64-pc-windows-gnu
powershell -ExecutionPolicy Bypass -File build.ps1
```

`build.ps1` runs the Rust, C++, and JS test suites before building (pass `-SkipTests` for a fast local rebuild). The output is placed in `dist/`.

## Credits

- [ValveResourceFormat](https://github.com/ValveResourceFormat/ValveResourceFormat)
- [GameTracking-Dota2](https://github.com/SteamDatabase/GameTracking-Dota2)
- [d2vpkr](https://github.com/dotabuff/d2vpkr)
- [dotaconstants](https://github.com/odota/dotaconstants)

---

Dota 2 and its assets belong to Valve Corporation.
This project is not affiliated with Valve and does not distribute original game files.
