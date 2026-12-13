# GTA VI Co-op Mod Universal (v1.4.5, Full Immersion Edition)

Standalone co-op mod in Rust for **GTA VI (Xbox build `1.0.2.1`, Title ID `7952987A`)** running on **LarpCity** (and compatible emulators). **100% standalone** (no Menyoo-DX12 needed, compatible with DLSS Frame Generation / Streamline, FSR 3, and Intel/AMD x86-64-v3).

> English translation of the upstream README, and an English build: the menu labels, HUD, toasts, notifications, log lines, installer output and source comments in this fork are all English. The original Brazilian Portuguese README is kept verbatim in [`README.pt-BR.md`](README.pt-BR.md).

---

## 🤖 Ready-made prompt so your friend's AI installs it automatically

Copy and paste the block below into the AI on your friend's PC (Antigravity, Cursor, Claude Code, Codex, etc.):

```text
Install and configure the GTA VI Co-op Universal mod (English fork build v1.4.10) on my PC from this repository:
https://github.com/ras-rap/gta6-coop-mod

Follow these steps exactly in this order, completely safely:
1. Locate my LarpCity folder, the one that contains `bin\larp.exe` (e.g. `C:\Larp-Oficial\bin\larp.exe`, or wherever it actually is on this PC). Confirm the game is not running; if it is, tell me to close it before copying any DLL.
2. FIRST MAKE A FULL BACKUP OF MY SOLO SAVE (`data\7952987A` inside the LarpCity folder, or `%LOCALAPPDATA%\larp\data\7952987A`) into a dated folder or zip, and tell me how many files were copied. Never delete or overwrite the original save.
3. Download the compiled package from this fork's release:
   https://github.com/ras-rap/gta6-coop-mod/releases/latest
   (file `GTA6-Coop-Mod-v1.4.10-Windows-x64-fork.zip`).
4. Install through LarpCity's `mods\` folder, which is the primary supported path. LarpCity loads every `.dll` and `.asi` it finds in `<LarpCity>\mods`, `<exe-dir>\mods` and `%LOCALAPPDATA%\larp\mods`:
   - Extract the package to a temporary folder.
   - Copy `target\release\dxgi.dll` to `<LarpCity>\mods\dxgi.dll`.
   - Copy `target\release\coop_core.dll` to `<LarpCity>\mods\coopStuff\coop_core.dll`.
   - `coopStuff` must sit beside the DLL: the mod resolves it from the folder the proxy was loaded from, never from `bin\`.
   - Do not also install into `bin\dxgi.dll`. Two copies means two main_tick hooks and two cores.
   - If `mods\` already contains a `dxgi.dll` from another mod, move that file aside first: LarpCity loads one file per name from each mods folder.
5. Tell me whether `LARP_NO_MODS=1` is set in my environment, because that disables the `mods\` loader completely and we would have to use the `bin\dxgi.dll` fallback instead.
6. Set `name=` in `<LarpCity>\mods\coopStuff\coop.ini` to my nickname. `coop.ini` only appears on the first boot, so create it yourself with `enabled=1`, `relay=72.60.255.96:7777`, `room=vice6` (or the private room code I give you) and the rest at defaults.
7. When done, confirm every installed file and the path of my save backup, and tell me how to launch the game and press `F5` -> `Rooms` -> `Refresh Online Room List` -> `Join` to play with the sky transition animation without closing the game.
8. Warn me before doing anything that leaves this PC: the `Publish Host Save to VPS now` menu entry, and the hardcoded `D:\Games\gta6-coop-mod\scripts\Hospedar-Coop.ps1` path, both send `data\7952987A\saves` to `72.60.255.96`.
```

---

## ✨ v1.4.0 features (Full Immersion)

- **Natural ride-along in the same car with `Y` / `Triangle` (controller) or `F` (keyboard): NO duplicated car!**
  - When you get within `5 m` of your friend's car, the HUD shows `[Y / F] Enter as Passenger with <Name>`.
  - Pressing **`Y` / `Triangle` / `F`** puts you straight into the **free passenger seat** (`set_ped_into_vehicle_direct` + `find_free_passenger_seat`) **without pulling your friend out of the driver's seat**!
  - On the driver's PC, the `VCP3` protocol identifies the real seat (`veh_seat` + `riding_slot`) and seats your friend's ped **in the passenger seat of YOUR real car**, without creating a second duplicated car!
  - Clean vehicle exit with the corrected native ABI (`BEGIN_EXIT_VEHICLE`), automatic door unlocking, and script-thread protection so the ped never tries to leave the seat by itself.
- **Floating 3D nametags above your friend's head (`GET_SCREEN_COORD_FROM_WORLD_COORD`):**
  - Shows real name plus distance (`Lucia • 12m`, `[PASSENGER]`, `[CAR]`, `[DOWNED - F11/Y]`) floating exactly above each partner's head (auto-hidden off-screen, during cutscenes, and when the game loses focus).
- **Combat, real shots, and replicated police cruisers:**
  - Synced real shots (`CoopEvent::Shot` + physics `WorldProbe` raycast), making the partner aim/shoot in the right direction and dealing real damage to NPCs/cops on the Host!
  - **Police cruisers (sirens on!) and vehicles near the Host** are now replicated live to the Client (in addition to up to 24 on-foot NPCs/cops).
- **Story partner reuse + cutscene protection and exact weather/time:**
  - Automatically reuses the story's Lucia/Jason if they are already in the scene (avoiding two duplicated Lucias).
  - Detects `IS_CUTSCENE_ACTIVE` and loading/fade screens to pause teleport/weather/nametags so cutscenes never break.
  - Exact clock sync (`h:m:s`) and weather blending (`GET_CURR_WEATHER_STATE` + `SET_CURR_WEATHER_STATE`) straight from the script thread.
- **Native Xbox controller (XInput) / PlayStation 5 and 4 support (DualSense / DualShock 4 via LarpCity's HID) + keyboard:**
  - Open the Co-op Menu with `F5` and navigate with the controller (`D-Pad` navigates, `A / Cross` confirms, `B / Circle` closes), plus `Y` (Ride-along / Revive), `X` (Pick Up Bag from Ground) and `LB + D-Pad Left/Right` (Curse / Greet).
- **Money bags, loot, jewels & shared real pickup (`object_pool` + inventory):**
  - Any bag, weapon, jewel or loot dropped on the ground near you is replicated on your friend's ground and disappears from both worlds when collected with **`E` / `X`** (crediting real money and items with the official GTA VI notification).
  - **Heist duffel bag on your back (3D `Duffel Bag`)** synced live, plus `Duo` menu options to drop a Money Bag (`$5,000`) or Jewelry/Gold (`$2,500`).
- **Cinematic sky transition (`sky_cam.rs`) + 100% crisp visual menu (`F5`):**
  - When joining a room via `F5 → Rooms`, the camera rises in 3 hops to the clouds, flies to the Host while syncing protagonist (`Jason ↔ Lucia`), weather, time, stars and NPCs, then descends right next to your friend **without closing the game**.
  - Compact solid Win32 windows (zero `WS_EX_LAYERED` over the game screen, zero transparency/CMD bug, zero hook into DX12/Streamline → DLSS Frame Generation intact).
- **Revive system with real ragdoll (`F11` / `Y`), voice & insults with NPC replies, anti-slow-motion (`1.0x`), and 3 co-op heists in free roam.**

---

## 🎮 Quick controls (keyboard and Xbox / PlayStation controller)

| Keyboard | Controller (Xbox / PS) | Action |
| :--- | :--- | :--- |
| **`F5`** | none (keyboard only: `LB + RB` is the game's own command) | Open / close the Co-op Menu (`D-Pad`/left stick move, `LB`/`RB` or `L1`/`R1` switch tabs, `A`/`Cross` confirms, `B`/`Circle` closes) |
| **`Home`** | **`LB + View/Back`** | **Hide / show the whole overlay** (HUD pill, menu and 3D nametags) |
| **`F`** | **`Y`** / **`Triangle`** | **Natural ride-along:** enter/leave the passenger seat of your friend's car (`<= 5 m`) |
| **`E`** | **`X`** / **`Square`** | Pick up money bag / loot / jewels dropped on the ground |
| **`F11`** | **`Y`** (near a downed partner) | Revive the downed partner / accept the `Jason ↔ Lucia` swap |
| **`Ctrl + F11`** | `Duo` menu | Request a coordinated `Jason ↔ Lucia` swap |
| **`PageUp`** | **`LB + D-Pad Left`** | Curse / insult with real voice (a nearby NPC answers with an insult!) |
| **`PageDown`** | **`LB + D-Pad Right`** | Greet with real voice (a nearby NPC answers!) |
| **`Ctrl + F8`** | none | Diagnostic: writes `coopStuff\veh_dump_N.txt` with the current car's data (for mapping colour/wrap) |
| **`F12`** | `Duo` menu | Ride in your partner's car or go to them (teleport) |
| **`End`** | `Rooms` menu | Pause / resume co-op (back to solo mode) |
| **`Insert`** | none | Live hot-reload of `coop_core.dll` |

---

## 🛠️ Building from source

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
```

The compiled DLLs land at `target\release\dxgi.dll` and `target\release\coop_core.dll`.

> **Legal notice:** this repository contains **only original Rust source code and helper scripts**. No game file, executable, asset, or data is included.

---

## 🍴 Fork build (`ras-rap/gta6-coop-mod`)

This fork exists to have a binary built from the `main` source, without depending on the original author's release package.

- Build: Rust `1.98.1` (`rust-toolchain.toml`), target `x86_64-pc-windows-msvc`, `target-cpu=x86-64-v3`, static CRT, `cargo build --release --workspace`.
- `.cargo/config.toml` fixed: upstream pinned `C:\Users\paulo\...\rust-lld.exe` and the `.xwin-splat` libs on drive `D:`, paths that only exist on the author's machine.
- `cargo test --workspace` passes before packaging.
- Package `GTA6-Coop-Mod-v1.4.10-Windows-x64-fork.zip`, same layout as the original release.
- Full English build: menu labels, HUD, toasts, notifications, log lines, installer output and source comments are translated. What stays in Portuguese is only the wire format, which has to match the relay and config: the `/salas` HTTP path, the `sala` JSON key, and the `coop.ini` keys (`enabled`, `relay`, `room`, `name`, ...).
- Version strings disagree upstream: this README's title says `v1.4.5`, the feature heading says `v1.4.0`, and the strings compiled into `coop_core.dll` say `v1.4.10`. The fork release is tagged `v1.4.10` to match the code.

### Install (primary path: the `mods\` folder)

LarpCity loads every `.dll` and `.asi` from `<LarpCity>\mods`, `<exe-dir>\mods` and `%LOCALAPPDATA%\larp\mods`, one file per name, first folder wins. This mod's DLL does not need to be the process-wide `dxgi.dll`, so `mods\` is the supported install path: no hijacking of the real `dxgi.dll`, no `dxgi_chain.dll` renaming, no interaction with OptiScaler, Menyoo-DX12 or ReShade.

Easiest: unzip the release package and run `0-INSTALAR-NO-LARP.cmd`. `scripts\Instalar-Coop.ps1` installs into `<LarpCity>\mods` by default and writes `Desinstalar-Coop.cmd` in the LarpCity root.

Manual layout:

```
<LarpCity>\mods\dxgi.dll
<LarpCity>\mods\coopStuff\coop_core.dll
<LarpCity>\mods\coopStuff\coop.ini          (created on first boot)
<LarpCity>\mods\coopStuff\coop_proxy.log    (written at runtime)
```

`coopStuff` is resolved beside the DLL that was loaded, never in `bin\`. Do not install into `mods\` and `bin\` at the same time: that would be two `main_tick` hooks and two cores, with duplicate sockets and overlay windows. If a `dxgi.dll` from another mod already occupies `mods\`, move it aside first, since only one file per name is loaded.

Check `<LarpCity>\mods\coopStuff\coop_proxy.log` after launching. It should contain `game_base detectado` and `hook main_tick instalado`. If `LARP_NO_MODS=1` is set in the environment, LarpCity ignores `mods\` entirely and the fallback below is the only option.

### Fallback: `bin\dxgi.dll` DXGI proxy

`scripts\Instalar-Coop.ps1 -Bin` (or `-Bin` with `0-INSTALAR-NO-LARP.cmd`) installs the old way:

```
<LarpCity>\bin\dxgi.dll
<LarpCity>\bin\coopStuff\coop_core.dll
```

There the DLL runs as the process's `dxgi.dll` and chain-loads a real DXGI implementation from `dxgi_chain.dll`, `dxgi_orig.dll`, `dxgi.dll.bak` or `System32\dxgi.dll`, in that order. A foreign `dxgi.dll` already in `bin\` is preserved as `dxgi.dll.bak` automatically. This path is what upstream tested, but it collides with any other DXGI proxy and is not needed under LarpCity.
