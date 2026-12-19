# AGENTS.md

## Project Overview

`sc-wisp` is a standalone, Steam-free Linux input mapper daemon and CLI for the
2026 Valve Steam Controller ("Triton"), written in Rust (edition 2024, MSRV 1.99).

- **Hardware protocol**: Talks directly to Triton hardware over `/dev/hidraw*`
  across USB wired (`28de:1302`), Bluetooth LE (`28de:1303`), and 2.4 GHz
  Proteus/Nereid wireless pucks (`28de:1304` / `28de:1305`, USB interfaces 2–5
  mapped to slots 0–3).
- **Virtual input & haptics**: Disables hardware lizard mode, maps inputs via
  YAML profiles (`desktop`, `gamepad`, `kbm`, `dualsense-gyro`, `passthrough`,
  plus user overrides in `$XDG_CONFIG_HOME/sc-wisp/profiles/*.yaml`), synthesizes
  virtual Xbox 360 or DualSense (+ 6-axis IMU) gamepads and a virtual
  mouse/keyboard over `/dev/uinput`, and forwards `FF_RUMBLE` and trackpad LRA
  haptics back to the controller.
- **Session D-Bus & CLI**: Exposes `org.scwisp.Input1` on the session bus for
  crash-safe profile leasing, hot-reloading, controller telemetry, and overlay
  signals. The single `sc-wisp` binary provides `daemon`, `status`, `profiles`,
  `set-profile`, `reload`, `inspect`, and `run` (which holds a profile lease for
  a child process and sets `SDL_JOYSTICK_HIDAPI_STEAM=0` when not in
  `passthrough`).
- **Nix packaging**: `flake.nix` builds with `crane` (`x86_64-linux`) and
  exports the `sc-wisp` package, `overlays.default`, `nixosModules.default`
  (`hardware.sc-wisp.enable` for udev rules and `uinput`), and
  `homeManagerModules.default` (`services.sc-wisp` systemd user service).

## Build, Test & Lint Commands

Use the Nix devShell when `cargo`/`rustc` are not on the host `PATH` (the
devShell also configures `mold` as the linker):

```bash
# Format, test, and lint (matches flake checks)
nix develop --command sh -c 'cargo fmt --check && cargo test && cargo clippy --all-targets -- --deny warnings'

# Nix packaging & flake checks (remember to `git add` new files first)
nix flake show
nix build --no-link .#sc-wisp
nix flake check
```

## Architecture & Conventions

### Module Layout (`src/`)

- `main.rs` — `clap` CLI subcommands (`daemon`, `status`, `profiles`,
  `set-profile`, `reload`, `inspect`, `run`) and `tracing-subscriber` setup
  (`RUST_LOG`, default `info`).
- `lib.rs` — Library root re-exporting all modules below.
- `protocol.rs` — Pure, byte-accurate Triton HID wire protocol following Valve's
  SDL3 HIDAPI Triton driver (`SDL_hidapi_steam_triton.c`): VID/PID constants,
  32-bit `Buttons` bitmask, `parse_packet` for input reports (`0x42`/`0x45`
  state, `0x47` timestamped state, `0x43` battery, `0x46`/`0x79` wireless
  events), and report builders for maintenance (`0x01`/`0x87`), rumble (`0x80`),
  haptic pulse (`0x81`), and haptic tick/click (`0x82`).
- `hidraw.rs` — `/sys/class/hidraw` sysfs discovery (`HID_ID` + `bInterfaceNumber`
  slot filtering for pucks) and non-blocking `HidrawDevice` I/O (`O_NONBLOCK |
  O_CLOEXEC`, `HIDIOCSFEATURE_64` ioctl).
- `inspect.rs` — Live hardware diagnostic inspector (`sc-wisp inspect`) reading
  `/dev/hidraw*` to print parsed buttons, Grip Sense, trackpads, IMU, battery,
  wireless events, and optional raw hex packets (with `--passive`, `--raw`,
  `--no-imu`, `--device`, and `--rate-ms`).
- `profile.rs` — `serde-saphyr` YAML profile schema, built-in presets, XDG
  `ProfileStore` loader, and Linux `KEY_*` evdev name mapping (`key_code`).
- `engine.rs` — Stateful per-controller `MapperEngine` translating `TritonState`
  under the active `Profile` into `EngineOutput`: system chords (`Steam+B`,
  `Steam`, `QAM+L1/R1`, `QAM`) with button suppression, stick modes (including
  Y-axis inversion to evdev convention), trackpad modes (mouse/trackball inertia,
  scroll wheel, D-pad, radial menus), gyro activation/modes (including raw IMU
  passthrough), and sub-pixel mouse accumulation.
- `uinput.rs` — Direct Linux `/dev/uinput` wrapper (`RawUinput`, `VirtualOutput`)
  using `#[repr(C)]` kernel ABI structs and `libc::ioctl`: manages composite
  mouse/keyboard + optional Xbox 360 or DualSense (with sibling
  `INPUT_PROP_ACCELEROMETER` motion node) devices, diffs held button/key sets,
  and polls `FF_RUMBLE` upload/erase/play events.
- `dbus.rs` — `zbus` session D-Bus service (`org.scwisp.Input1` /
  `/org/scwisp/Input1`), `SharedState` (LIFO lease stack, base profile,
  controller list), `NameOwnerChanged` owner watcher for crash-safe lease
  cleanup, and async CLI client helpers (`CliLease`, `client_*`).
- `daemon.rs` — 250 Hz (`4ms` tick) async daemon loop coordinating 1s hotplug
  rescans, non-blocking HID packet draining, lizard-mode/IMU maintenance,
  virtual output lifecycle/reconfiguration, rumble/haptic forwarding, and D-Bus
  signals.

### Conventions & Invariants

- **Formatting & lints**: Rust 2024 edition (`style_edition = "2024"` in
  `rustfmt.toml`); Clippy warnings are denied (`--all-targets -- --deny warnings`)
  in `flake.nix`.
- **Direct Linux FFI**: `hidraw` and `uinput` talk directly to kernel ioctls via
  `libc` with no external evdev/hidapi wrapper crate. Keep `unsafe` confined to
  `hidraw.rs` and `uinput.rs` and preserve the kernel ABI struct size tests in
  `uinput::tests`.
- **Hardware watchdogs & cleanup**:
  - Refresh the lizard-mode-off / IMU feature report every
    `MAINTENANCE_INTERVAL_MS` (3000 ms; hardware watchdog resets at ~5 s) and
    immediately on IMU mode changes or wireless reconnects.
  - Resend active rumble every `RUMBLE_RESEND_INTERVAL_MS` (40 ms; hardware
    timeout ~50 ms) as well as on every change (including `(0, 0)` stop).
  - Always call `VirtualOutput::release_all()` before dropping virtual devices
    on disconnect, `passthrough` switch, or shutdown.
- **YAML profile schema**: Config types use `serde-saphyr` with
  `#[serde(rename_all = "kebab-case")]` and `deny_unknown_fields`. All built-in
  profiles must round-trip cleanly through YAML.
- **Leases & passthrough**: Active leases form a stack (`leases.last()` overrides
  `base_profile`). In `passthrough`, virtual `uinput` devices are torn down and
  `OwnedHidrawPaths` returns empty so apps can read raw Triton `hidraw`
  directly. Profile cycling (`QAM + L1/R1`) skips `passthrough` profiles.
- **Testing**: Keep unit tests hardware-free and co-located in `#[cfg(test)]`
  modules (synthetic HID packets, temp sysfs trees, temp YAML dirs, deterministic
  engine frame tests, `SharedState` lease/cycle tests, and uinput ABI size tests).
- **Errors & logging**: Use `anyhow::Result` with `.context(...)` internally,
  `zbus::fdo::Result` for D-Bus errors, and structured `tracing` logs.

## Git & Workflow Preferences

- Make small, focused commits with concise imperative messages.
- Include a `Co-Authored-By:` trailer citing the AI model/agent on commits you
  author. Ensure you accurately cite the specific model version.
- Run formatting, tests, and clippy before committing Rust changes; validate
  Nix builds/evals before committing Nix changes.
