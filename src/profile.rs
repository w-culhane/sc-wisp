//! YAML controller profile definitions, built-in presets, and user profile loading.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use xdg::BaseDirectories;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VirtualGamepadKind {
    /// Standard Xbox 360 virtual controller (universal XInput compatibility).
    #[default]
    Xbox360,
    /// Virtual DualSense with 6-axis IMU motion node (for emulators and native-gyro games).
    DualSense,
    /// Do not create a virtual gamepad (keyboard + mouse only, or passthrough).
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StickMode {
    #[default]
    Gamepad,
    Wasd,
    Arrows,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GamepadButton {
    South,
    East,
    West,
    North,
    L1,
    R1,
    L2,
    R2,
    L3,
    R3,
    View,
    Menu,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemActionKind {
    Guide,
    QuickAccess,
    Close,
    PrevProfile,
    NextProfile,
}

impl SystemActionKind {
    /// D-Bus event name for actions forwarded to external listeners.
    /// Returns `None` for daemon-internal actions (such as profile cycling).
    pub fn dbus_name(self) -> Option<&'static str> {
        Some(match self {
            Self::Guide => "guide",
            Self::QuickAccess => "quick_access",
            Self::Close => "close",
            Self::PrevProfile | Self::NextProfile => return None,
        })
    }
}

/// Target action bound to a paddle, trackpad click, button, or radial slice.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", tag = "type", content = "value")]
pub enum Action {
    #[default]
    None,
    Gamepad(GamepadButton),
    Key(String),
    Mouse(MouseButton),
    System(SystemActionKind),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct RadialSlice {
    pub label: String,
    pub action: Action,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", tag = "mode", deny_unknown_fields)]
pub enum TrackpadMode {
    #[default]
    Disabled,
    Mouse {
        #[serde(default = "default_mouse_sensitivity")]
        sensitivity: f32,
        #[serde(default = "default_true")]
        trackball: bool,
        #[serde(default = "default_friction")]
        friction: f32,
        #[serde(default)]
        click: Action,
    },
    ScrollWheel {
        #[serde(default = "default_scroll_sensitivity")]
        sensitivity: f32,
        #[serde(default)]
        click: Action,
    },
    Dpad {
        #[serde(default)]
        require_click: bool,
    },
    RadialMenu {
        slices: Vec<RadialSlice>,
        #[serde(default = "default_true")]
        require_click: bool,
    },
}

fn default_mouse_sensitivity() -> f32 {
    900.0
}
fn default_scroll_sensitivity() -> f32 {
    14.0
}
fn default_friction() -> f32 {
    6.0
}
fn default_true() -> bool {
    true
}
fn default_gyro_sensitivity() -> f32 {
    180.0
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct TrackpadConfig {
    #[serde(flatten)]
    pub mode: TrackpadMode,
    pub haptics: bool,
}

impl Default for TrackpadConfig {
    fn default() -> Self {
        Self {
            mode: TrackpadMode::Disabled,
            haptics: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GyroMode {
    #[default]
    Off,
    Mouse,
    RightStick,
    Passthrough,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GyroActivation {
    Always,
    #[default]
    GripSense,
    RightStickTouch,
    RightPadTouch,
    LeftTrigger,
    GripOrRightPad,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct GyroConfig {
    pub mode: GyroMode,
    pub activation: GyroActivation,
    pub sensitivity: f32,
    pub invert_x: bool,
    pub invert_y: bool,
}

impl Default for GyroConfig {
    fn default() -> Self {
        Self {
            mode: GyroMode::Off,
            activation: GyroActivation::GripSense,
            sensitivity: default_gyro_sensitivity(),
            invert_x: false,
            invert_y: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct PaddleBindings {
    pub l4: Action,
    pub r4: Action,
    pub l5: Action,
    pub r5: Action,
}

/// Complete controller behavior profile.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub virtual_gamepad: VirtualGamepadKind,
    /// When true, the daemon yields virtual remapping and returns no masked
    /// `/dev/hidraw*` paths so applications can access raw Triton hardware directly.
    pub passthrough: bool,
    pub left_stick: StickMode,
    pub right_stick: StickMode,
    pub left_pad: TrackpadConfig,
    pub right_pad: TrackpadConfig,
    pub gyro: GyroConfig,
    pub paddles: PaddleBindings,
    /// Optional remaps for standard buttons (`a`, `b`, `x`, `y`, `l1`, `r1`, `l2`, `r2`, `view`, `menu`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buttons: BTreeMap<String, Action>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "gamepad".into(),
            virtual_gamepad: VirtualGamepadKind::Xbox360,
            passthrough: false,
            left_stick: StickMode::Gamepad,
            right_stick: StickMode::Gamepad,
            left_pad: TrackpadConfig::default(),
            right_pad: TrackpadConfig::default(),
            gyro: GyroConfig::default(),
            paddles: PaddleBindings::default(),
            buttons: BTreeMap::new(),
        }
    }
}

impl Profile {
    pub fn needs_imu(&self) -> bool {
        !self.passthrough && self.gyro.mode != GyroMode::Off
    }

    /// Built-in profiles shipped out of the box.
    pub fn builtins() -> Vec<Self> {
        vec![
            Self::desktop(),
            Self::dualsense_gyro(),
            Self::gamepad(),
            Self::kbm(),
            Self::passthrough(),
        ]
    }

    pub fn desktop() -> Self {
        Self {
            name: "desktop".into(),
            virtual_gamepad: VirtualGamepadKind::Xbox360,
            passthrough: false,
            left_stick: StickMode::Gamepad,
            right_stick: StickMode::Gamepad,
            left_pad: TrackpadConfig {
                mode: TrackpadMode::ScrollWheel {
                    sensitivity: 12.0,
                    click: Action::Mouse(MouseButton::Middle),
                },
                haptics: true,
            },
            right_pad: TrackpadConfig {
                mode: TrackpadMode::Mouse {
                    sensitivity: 850.0,
                    trackball: true,
                    friction: 5.5,
                    click: Action::Mouse(MouseButton::Left),
                },
                haptics: true,
            },
            gyro: GyroConfig::default(),
            paddles: PaddleBindings {
                l4: Action::Mouse(MouseButton::Back),
                r4: Action::Mouse(MouseButton::Right),
                l5: Action::Key("f11".into()),
                r5: Action::Key("esc".into()),
            },
            buttons: BTreeMap::new(),
        }
    }

    pub fn gamepad() -> Self {
        Self {
            name: "gamepad".into(),
            virtual_gamepad: VirtualGamepadKind::Xbox360,
            passthrough: false,
            left_stick: StickMode::Gamepad,
            right_stick: StickMode::Gamepad,
            left_pad: TrackpadConfig {
                mode: TrackpadMode::Dpad {
                    require_click: false,
                },
                haptics: true,
            },
            right_pad: TrackpadConfig {
                mode: TrackpadMode::Mouse {
                    sensitivity: 900.0,
                    trackball: true,
                    friction: 6.0,
                    click: Action::Gamepad(GamepadButton::R3),
                },
                haptics: true,
            },
            gyro: GyroConfig {
                mode: GyroMode::Mouse,
                activation: GyroActivation::GripSense,
                sensitivity: 180.0,
                invert_x: false,
                invert_y: false,
            },
            paddles: PaddleBindings {
                l4: Action::Gamepad(GamepadButton::L3),
                r4: Action::Gamepad(GamepadButton::R3),
                l5: Action::Gamepad(GamepadButton::South),
                r5: Action::Gamepad(GamepadButton::East),
            },
            buttons: BTreeMap::new(),
        }
    }

    pub fn kbm() -> Self {
        let mut buttons = BTreeMap::new();
        buttons.insert("a".into(), Action::Key("space".into()));
        buttons.insert("b".into(), Action::Key("esc".into()));
        buttons.insert("x".into(), Action::Key("r".into()));
        buttons.insert("y".into(), Action::Key("tab".into()));
        buttons.insert("l1".into(), Action::Key("q".into()));
        buttons.insert("r1".into(), Action::Key("e".into()));
        buttons.insert("l2".into(), Action::Mouse(MouseButton::Right));
        buttons.insert("r2".into(), Action::Mouse(MouseButton::Left));
        buttons.insert("view".into(), Action::Key("tab".into()));
        buttons.insert("menu".into(), Action::Key("esc".into()));

        Self {
            name: "kbm".into(),
            virtual_gamepad: VirtualGamepadKind::None,
            passthrough: false,
            left_stick: StickMode::Wasd,
            right_stick: StickMode::Disabled,
            left_pad: TrackpadConfig {
                mode: TrackpadMode::RadialMenu {
                    slices: vec![
                        RadialSlice {
                            label: "1".into(),
                            action: Action::Key("1".into()),
                        },
                        RadialSlice {
                            label: "2".into(),
                            action: Action::Key("2".into()),
                        },
                        RadialSlice {
                            label: "3".into(),
                            action: Action::Key("3".into()),
                        },
                        RadialSlice {
                            label: "4".into(),
                            action: Action::Key("4".into()),
                        },
                    ],
                    require_click: true,
                },
                haptics: true,
            },
            right_pad: TrackpadConfig {
                mode: TrackpadMode::Mouse {
                    sensitivity: 950.0,
                    trackball: true,
                    friction: 5.5,
                    click: Action::Mouse(MouseButton::Left),
                },
                haptics: true,
            },
            gyro: GyroConfig {
                mode: GyroMode::Mouse,
                activation: GyroActivation::GripSense,
                sensitivity: 180.0,
                invert_x: false,
                invert_y: false,
            },
            paddles: PaddleBindings {
                l4: Action::Key("shift".into()),
                r4: Action::Key("space".into()),
                l5: Action::Key("ctrl".into()),
                r5: Action::Key("e".into()),
            },
            buttons,
        }
    }

    pub fn dualsense_gyro() -> Self {
        Self {
            name: "dualsense-gyro".into(),
            virtual_gamepad: VirtualGamepadKind::DualSense,
            passthrough: false,
            left_stick: StickMode::Gamepad,
            right_stick: StickMode::Gamepad,
            left_pad: TrackpadConfig {
                mode: TrackpadMode::Dpad {
                    require_click: false,
                },
                haptics: true,
            },
            right_pad: TrackpadConfig {
                mode: TrackpadMode::Mouse {
                    sensitivity: 800.0,
                    trackball: false,
                    friction: 6.0,
                    click: Action::Mouse(MouseButton::Left),
                },
                haptics: true,
            },
            gyro: GyroConfig {
                mode: GyroMode::Passthrough,
                activation: GyroActivation::Always,
                sensitivity: 180.0,
                invert_x: false,
                invert_y: false,
            },
            paddles: PaddleBindings {
                l4: Action::Gamepad(GamepadButton::L3),
                r4: Action::Gamepad(GamepadButton::R3),
                l5: Action::Gamepad(GamepadButton::View),
                r5: Action::Gamepad(GamepadButton::Menu),
            },
            buttons: BTreeMap::new(),
        }
    }

    pub fn passthrough() -> Self {
        Self {
            name: "passthrough".into(),
            virtual_gamepad: VirtualGamepadKind::None,
            passthrough: true,
            left_stick: StickMode::Disabled,
            right_stick: StickMode::Disabled,
            left_pad: TrackpadConfig::default(),
            right_pad: TrackpadConfig::default(),
            gyro: GyroConfig::default(),
            paddles: PaddleBindings::default(),
            buttons: BTreeMap::new(),
        }
    }
}

/// Collection of built-in profiles overlaid with user YAML profiles in
/// `$XDG_CONFIG_HOME/sc-wisp/profiles/*.yaml`.
#[derive(Clone, Debug)]
pub struct ProfileStore {
    profiles: BTreeMap<String, Profile>,
}

impl ProfileStore {
    pub fn load() -> Result<Self> {
        let dir = BaseDirectories::with_prefix("sc-wisp")
            .get_config_home()
            .map(|p| p.join("profiles"));
        Self::load_with_dir(dir.as_deref())
    }

    pub fn load_with_dir(user_dir: Option<&Path>) -> Result<Self> {
        let mut profiles: BTreeMap<String, Profile> = Profile::builtins()
            .into_iter()
            .map(|p| (p.name.clone(), p))
            .collect();

        if let Some(dir) = user_dir
            && dir.is_dir()
        {
            for entry in fs::read_dir(dir)
                .with_context(|| format!("Failed to read profiles dir '{}'", dir.display()))?
            {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
                    continue;
                }
                let contents = fs::read_to_string(&path)
                    .with_context(|| format!("Failed to read '{}'", path.display()))?;
                let mut profile: Profile = serde_saphyr::from_str(&contents)
                    .with_context(|| format!("Failed to parse '{}'", path.display()))?;
                if profile.name.trim().is_empty()
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    profile.name = stem.to_owned();
                }
                profiles.insert(profile.name.clone(), profile);
            }
        }
        Ok(Self { profiles })
    }

    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.profiles.get(name)
    }

    pub fn names(&self) -> Vec<String> {
        self.profiles.keys().cloned().collect()
    }

    pub fn user_profiles_dir() -> Option<PathBuf> {
        BaseDirectories::with_prefix("sc-wisp")
            .get_config_home()
            .map(|p| p.join("profiles"))
    }
}

/// Map a human-readable key name to a Linux `KEY_*` evdev code.
pub fn key_code(name: &str) -> Option<u16> {
    Some(match name.to_ascii_lowercase().as_str() {
        "esc" | "escape" => 1,
        "1" => 2,
        "2" => 3,
        "3" => 4,
        "4" => 5,
        "5" => 6,
        "6" => 7,
        "7" => 8,
        "8" => 9,
        "9" => 10,
        "0" => 11,
        "minus" | "-" => 12,
        "equal" | "=" => 13,
        "backspace" => 14,
        "tab" => 15,
        "q" => 16,
        "w" => 17,
        "e" => 18,
        "r" => 19,
        "t" => 20,
        "y" => 21,
        "u" => 22,
        "i" => 23,
        "o" => 24,
        "p" => 25,
        "enter" | "return" => 28,
        "ctrl" | "lctrl" => 29,
        "a" => 30,
        "s" => 31,
        "d" => 32,
        "f" => 33,
        "g" => 34,
        "h" => 35,
        "j" => 36,
        "k" => 37,
        "l" => 38,
        "shift" | "lshift" => 42,
        "z" => 44,
        "x" => 45,
        "c" => 46,
        "v" => 47,
        "b" => 48,
        "n" => 49,
        "m" => 50,
        "alt" | "lalt" => 56,
        "space" => 57,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,
        "up" => 103,
        "left" => 105,
        "right" => 106,
        "down" => 108,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_round_trip_through_yaml_and_user_profiles_override() {
        for builtin in Profile::builtins() {
            let yaml = serde_saphyr::to_string(&builtin).unwrap();
            let parsed: Profile = serde_saphyr::from_str(&yaml).unwrap();
            assert_eq!(parsed, builtin);
        }

        let dir = tempfile::tempdir().unwrap();
        let custom = Profile {
            name: "fps-gyro".into(),
            ..Profile::gamepad()
        };
        fs::write(
            dir.path().join("fps-gyro.yaml"),
            serde_saphyr::to_string(&custom).unwrap(),
        )
        .unwrap();
        let store = ProfileStore::load_with_dir(Some(dir.path())).unwrap();
        assert!(store.get("fps-gyro").is_some());
        assert!(store.get("desktop").is_some());
        assert!(store.get("dualsense-gyro").unwrap().needs_imu());
        assert!(!store.get("passthrough").unwrap().needs_imu());
    }
}
