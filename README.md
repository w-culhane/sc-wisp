# sc-wisp

Steam-free Linux input mapper daemon for the **2026 Steam Controller ("Triton")**.

`sc-wisp` speaks Valve's Triton HID protocol directly over `/dev/hidraw*` (USB wired `28de:1302`, Bluetooth LE `28de:1303`, and 2.4 GHz Puck `28de:1304`/`1305` up to 4 slots), disables lizard mode cleanly, synthesizes virtual **Xbox 360** or **DualSense (with native IMU)** gamepads plus **mouse + keyboard** via `/dev/uinput`, routes `FF_RUMBLE` and trackpad LRA haptic ticks, and exposes the `org.soltra.Input1` session D-Bus API for Soltra and future radial/touch-menu overlays.

## Usage

```bash
# Run the background daemon (default profile: desktop)
sc-wisp daemon

# Inspect connected controllers, active profile, and owned hidraw paths
sc-wisp status

# List built-in and user YAML profiles (~/.config/sc-wisp/profiles/*.yaml)
sc-wisp profiles

# Switch the base profile manually
sc-wisp set-profile gamepad
```

## Built-in Profiles

- `desktop` — Gamepad buttons for couch UI navigation + right trackpad as trackball mouse + left trackpad scroll wheel + L4/R4 mouse clicks.
- `gamepad` — Virtual Xbox 360 gamepad + Grip Sense gyro-to-mouse + right trackpad mouse/trackball + L4/R4/L5/R5 paddles + trackpad haptics.
- `kbm` — Full keyboard & mouse emulation (left stick WASD, right trackpad mouse, Grip Sense gyro-to-mouse, left trackpad 8-slice radial/scroll, paddles mapped to keys).
- `wii` — Virtual DualSense with native 6-axis IMU passthrough for Dolphin Wii Pointer/MotionPlus (works inside `bwrap --unshare-net`).
- `passthrough` — Yields virtual remapping and returns no masked `hidraw` paths so a game can read Triton directly via SDL3.

## D-Bus Contract (`org.soltra.Input1`)

- **Service / Path / Interface:** `org.soltra.Input1` / `/org/soltra/Input1` / `org.soltra.Input1`
- **Methods:**
  - `AcquireProfile(profile: s, game_id: s) -> (lease_id: t, hidraw_paths: as)` (crash-safe lease tied to caller's D-Bus unique name)
  - `ReleaseProfile(lease_id: t)`
  - `ListProfiles() -> as`
  - `ListControllers() -> a(usybs)` `(slot, transport, battery_pct, charging, hidraw_path)`
  - `ActiveProfile() -> s`
  - `OwnedHidrawPaths() -> as`
  - `SetBaseProfile(profile: s)`
- **Signals:**
  - `ControllersChanged()`
  - `ProfileChanged(profile: s)`
  - `SystemAction(action: s)` (`"steam"`, `"qam"`, `"stop_game"`)
  - `MenuUpdated(pad: s, visible: b, active_slice: i32, labels: as)` (for future visual radial/touch-menu overlay renderers)
