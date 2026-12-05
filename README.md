
<div align="center">

<img src="res/icon.png" width="96" alt="Dota Skins Launcher">

# Dota Skins Launcher

A launcher for local cosmetic customization in Dota 2  
with presets, 3D previews, and in-game customization.

**English** · [Русский](README.ru.md)

`Windows x64` · `Rust / C++` · `RU / EN`

<a href="https://discord.gg/vyTYqfvQY2">
  <img src="https://img.shields.io/badge/Discord-Join%20the%20community-5865F2?style=for-the-badge&amp;logo=discord&amp;logoColor=white" alt="Join our Discord community">
</a>

</div>

---

## Features

- **Hero Cosmetics** — individual items, sets, Arcanas, Personas, Automata, and styles.
- **Map Cosmetics** — couriers, wards, creeps, towers, emblems, weather effects, terrains, and HUDs.
- **3D Preview** — preview individual items and complete hero sets.
- **Presets & Favorites** — save custom loadouts, search and filter items.
- **In-Game Interface** — switch items and styles without leaving the game.
- **Taunts** — local playback without cooldowns.

All changes are visible only in your game client and do not affect your Steam inventory.

## Quick Start

1. Extract the prebuilt release or [build from source](#build-from-source).
2. Run `dota-skins-launcher.exe` as administrator.
3. Wait for the required components to download automatically.
4. Verify the Dota 2 installation path in the settings.
5. Select your cosmetics and click **Launch Dota 2**.

Keep the launcher running to use the in-game interface.

## Operating Modes

| Mode | Description |
| :--- | :--- |
| **In-Memory** | Changes cosmetics directly in the running game. Enabled by default. |
| **Files / VPK** | Modifies game resources with an option to restore the original files. |

Original files can be restored through the launcher settings or by verifying game file integrity in Steam.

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

- [Source2Viewer-CLI](https://github.com/ValveResourceFormat/ValveResourceFormat)
- [GameTracking-Dota2](https://github.com/SteamDatabase/GameTracking-Dota2)
- [d2vpkr](https://github.com/dotabuff/d2vpkr)
- [dotaconstants](https://github.com/odota/dotaconstants)

---

Dota 2 and its assets belong to Valve Corporation.
This project is not affiliated with Valve and does not distribute original game files.
