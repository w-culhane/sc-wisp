# sc-wisp

Standalone, Steam-free Linux input mapper daemon for the **2026 Steam Controller ("Triton")**.

`sc-wisp` speaks Valve's Triton HID protocol directly over `/dev/hidraw*` (USB wired `28de:1302`, Bluetooth LE `28de:1303`, and 2.4 GHz Proteus/Nereid Pucks `28de:1304`/`1305` with up to 4 slots), disables lizard mode cleanly, synthesizes virtual **Xbox 360** or **DualSense (with native 6-axis IMU)** gamepads plus **mouse + keyboard** via `/dev/uinput`, routes `FF_RUMBLE` and trackpad LRA haptic ticks, and exposes the `org.scwisp.Input1` session D-Bus API for launchers, desktop integrations, and overlay renderers.

## Usage

```bash
# Run the background daemon (default profile: desktop)
sc-wisp daemon

# Launch any game, emulator, or app under a crash-safe profile lease
# (also sets SDL_JOYSTICK_HIDAPI_STEAM=0 automatically to avoid double-input)
sc-wisp run --profile gamepad -- ./my-game
sc-wisp run --profile dualsense-gyro -- dolphin-emu -b -e game.rvz

# Inspect connected controllers, active profile, and masked hidraw paths
sc-wisp status

# List or hot-reload built-in and user YAML profiles (~/.config/sc-wisp/profiles/*.yaml)
sc-wisp profiles
sc-wisp reload

# Switch the base profile manually
sc-wisp set-profile gamepad

# Dump live buttons, Grip Sense, trackpads, IMU, battery, and optional raw hex
sc-wisp inspect --raw
sc-wisp inspect --passive   # read-only snooping while sc-wisp daemon is running
```

## Built-in Profiles

- `desktop` — Virtual Xbox 360 gamepad for couch UI navigation + right trackpad trackball mouse + left trackpad scroll wheel + L4/R4 back/right-click.
- `gamepad` — Virtual Xbox 360 gamepad + Grip Sense gyro-to-mouse + right trackpad mouse/trackball + left trackpad D-pad + L4/R4/L5/R5 paddles + trackpad haptics.
- `kbm` — Full keyboard & mouse emulation (left stick WASD, right trackpad mouse/trackball, Grip Sense gyro-to-mouse, left trackpad 4-slice radial menu with haptic ticks, paddles mapped to keys).
- `dualsense-gyro` — Virtual DualSense with native 6-axis IMU passthrough (`INPUT_PROP_ACCELEROMETER`) for motion-aware emulators (Dolphin, Cemu, Switch) and native-gyro PC games.
- `passthrough` — Yields virtual remapping and returns no masked `hidraw` paths so an application can read Triton directly via SDL3.

## Built-in Controller Chords

- **`QAM + L1` / `QAM + R1`** — Cycle to the previous/next profile directly from the controller (with haptic tick confirmation).
- **`Steam` (tap)** — Emits D-Bus `SystemAction("guide")`.
- **`QAM` (tap)** — Emits D-Bus `SystemAction("quick_access")`.
- **`Steam + B`** — Emits D-Bus `SystemAction("close")`.

## D-Bus API (`org.scwisp.Input1`)

Any launcher, desktop shell, or overlay renderer can talk to `sc-wisp` on the session bus:

- **Service / Path / Interface:** `org.scwisp.Input1` / `/org/scwisp/Input1` / `org.scwisp.Input1`
- **Methods:**
  - `AcquireProfile(profile: s, app_id: s) -> (lease_id: t, hidraw_paths: as)` (crash-safe lease tied to caller's D-Bus unique name)
  - `ReleaseProfile(lease_id: t)`
  - `ListProfiles() -> as`
  - `ReloadProfiles() -> as`
  - `ListControllers() -> a(usybs)` `(slot, transport, battery_pct, charging, hidraw_path)`
  - `ActiveProfile() -> s`
  - `OwnedHidrawPaths() -> as`
  - `SetBaseProfile(profile: s)`
- **Signals:**
  - `ControllersChanged()`
  - `ProfileChanged(profile: s)`
  - `SystemAction(action: s)` (`"guide"`, `"quick_access"`, `"close"`)
  - `MenuUpdated(pad: s, visible: b, active_slice: i32, labels: as)` (for visual radial/touch-menu overlay renderers)
