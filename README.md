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

- **Hero Cosmetics** — individual items, sets, Arcanas, Personas, Automata, styles, and ability effects.
- **Gems** — Prismatic, Ethereal (with custom colors), and Kinetic gems in the launcher and in-game.
- **Map Cosmetics** — couriers, wards, creeps, towers, emblems, weather and river effects, terrains, and HUDs.
- **3D Preview** — native model, material, and particle loading directly from Dota 2.
- **Presets & Custom Files** — save loadouts, search and filter items, or attach your own VPK/files.
- **In-Game Interface** — switch items, styles, and gems without leaving the game.
- **Taunts** — local playback without cooldowns.

All changes are visible only in your game client and do not affect your Steam inventory.

## Quick Start

1. Download and extract the [latest release](https://github.com/rcvv11/dota-skins-launcher/releases/latest) or [build from source](#build-from-source).
2. Run `dota-skins-launcher.exe` as administrator.
3. Wait for the item catalog to download automatically.
4. Verify the Dota 2 installation path in the settings.
5. Select your cosmetics and click **Launch Dota 2**.

Keep the launcher running to use the in-game interface.

## Operating Modes

| Mode | Description |
| :--- | :--- |
| **In-Memory** | Changes cosmetics directly in the running game. Enabled by default. |
| **Files / VPK** | Modifies game resources with an option to restore the original files. |

Both modes can change game configuration files, including `autoexec.cfg` and GSI. For file mode, choose a dedicated empty folder inside `game`. To undo launcher changes, open **Settings** → **Revert everything** (and verify game file integrity in Steam if needed).

> [!WARNING]
> This project uses DLL injection and game file modification.
> Using it may result in an account ban, including a VAC ban.
> Use at your own risk.

## Build from Source

### Requirements

- [Rust](https://rustup.rs)
- [MinGW-w64 / w64devkit](https://github.com/skeeto/w64devkit/releases)

Add the compiler to your `PATH` and run the following commands in PowerShell:

```powershell
rustup default stable-x86_64-pc-windows-gnu
powershell -ExecutionPolicy Bypass -File build.ps1
```

The build output is located in the `dist/` directory.

## Credits

- [ValveResourceFormat](https://github.com/ValveResourceFormat/ValveResourceFormat)
- [GameTracking-Dota2](https://github.com/SteamDatabase/GameTracking-Dota2)
- [d2vpkr](https://github.com/dotabuff/d2vpkr)
- [dotaconstants](https://github.com/odota/dotaconstants)

---

Dota 2 and its assets belong to Valve Corporation.
This project is not affiliated with Valve and does not distribute original game files.
