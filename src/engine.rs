//! Stateful input translation engine: Triton raw state -> virtual gamepad,
//! mouse/trackball, keyboard, trackpad haptics, system chords, and radial menu state.

use std::collections::BTreeSet;
use std::f32::consts::PI;

use crate::profile::{
    Action, GamepadButton, GyroActivation, GyroMode, MouseButton, Profile, StickMode,
    SystemActionKind, TrackpadConfig, TrackpadMode,
};
use crate::protocol::{Buttons, HapticCommand, HapticSide, TritonState};

/// Normalized deadzone radius for radial menus and D-pad trackpads.
const PAD_DEADZONE: f32 = 0.22;
/// Stick threshold for digital WASD / arrow emulation.
const STICK_DIGITAL_THRESHOLD: i16 = 12_000;
/// Trigger threshold when a trigger is bound to a digital mouse/key action.
const TRIGGER_DIGITAL_THRESHOLD: u16 = 8_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GamepadFrame {
    pub buttons: BTreeSet<GamepadButton>,
    pub left_stick: (i16, i16),
    pub right_stick: (i16, i16),
    pub trigger_left: u16,
    pub trigger_right: u16,
    /// Optional raw IMU forwarded to a virtual DualSense motion node.
    pub imu: Option<([i16; 3], [i16; 3])>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuUpdate {
    pub pad: &'static str,
    pub visible: bool,
    pub active_slice: i32,
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineOutput {
    pub gamepad: GamepadFrame,
    pub mouse_dx: i32,
    pub mouse_dy: i32,
    pub scroll_v: i32,
    pub mouse_buttons: BTreeSet<MouseButton>,
    pub keys_held: BTreeSet<u16>,
    pub haptics: Vec<(HapticSide, HapticCommand, i8)>,
    pub system_actions: Vec<SystemActionKind>,
    pub menu_updates: Vec<MenuUpdate>,
}

#[derive(Default)]
struct TrackpadTracker {
    was_touched: bool,
    was_clicked: bool,
    last_x: f32,
    last_y: f32,
    vel_x: f32,
    vel_y: f32,
    scroll_accum: f32,
    coast_tick_accum: f32,
    active_slice: Option<usize>,
    menu_visible: bool,
}

/// Stateful per-controller mapper translating raw Triton frames under the active [`Profile`].
pub struct MapperEngine {
    left_pad: TrackpadTracker,
    right_pad: TrackpadTracker,
    mouse_rem_x: f32,
    mouse_rem_y: f32,
    prev_steam: bool,
    prev_qam: bool,
    prev_l1: bool,
    prev_r1: bool,
    steam_chord_used: bool,
    qam_chord_used: bool,
}

impl Default for MapperEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MapperEngine {
    pub fn new() -> Self {
        Self {
            left_pad: TrackpadTracker::default(),
            right_pad: TrackpadTracker::default(),
            mouse_rem_x: 0.0,
            mouse_rem_y: 0.0,
            prev_steam: false,
            prev_qam: false,
            prev_l1: false,
            prev_r1: false,
            steam_chord_used: false,
            qam_chord_used: false,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn process(
        &mut self,
        state: &TritonState,
        profile: &Profile,
        dt_secs: f32,
    ) -> EngineOutput {
        let mut out = EngineOutput::default();
        if profile.passthrough {
            return out;
        }
        let dt = dt_secs.clamp(0.001, 0.1);
        let btns = state.buttons;

        // 1. System buttons & chords:
        //    - Steam + B => Close; plain Steam tap on release => Guide
        //    - QAM + L1 / R1 => PrevProfile / NextProfile; plain QAM tap on release => QuickAccess
        let steam = btns.has(Buttons::STEAM);
        let qam = btns.has(Buttons::QAM);
        let l1 = btns.has(Buttons::L1);
        let r1 = btns.has(Buttons::R1);

        if steam && btns.has(Buttons::B) && !self.steam_chord_used {
            self.steam_chord_used = true;
            out.system_actions.push(SystemActionKind::Close);
            out.haptics
                .push((HapticSide::Both, HapticCommand::Click, 0));
        }
        if !steam && self.prev_steam {
            if !self.steam_chord_used {
                out.system_actions.push(SystemActionKind::Guide);
            }
            self.steam_chord_used = false;
        }

        if qam && l1 && !self.prev_l1 {
            self.qam_chord_used = true;
            out.system_actions.push(SystemActionKind::PrevProfile);
            out.haptics
                .push((HapticSide::Left, HapticCommand::Tick, -4));
        }
        if qam && r1 && !self.prev_r1 {
            self.qam_chord_used = true;
            out.system_actions.push(SystemActionKind::NextProfile);
            out.haptics
                .push((HapticSide::Right, HapticCommand::Tick, -4));
        }
        if !qam && self.prev_qam {
            if !self.qam_chord_used {
                out.system_actions.push(SystemActionKind::QuickAccess);
            }
            self.qam_chord_used = false;
        }

        self.prev_steam = steam;
        self.prev_qam = qam;
        self.prev_l1 = l1;
        self.prev_r1 = r1;

        // Suppress buttons consumed by active chords.
        let suppress_b = steam && self.steam_chord_used;
        let suppress_shoulders = qam && self.qam_chord_used;

        // 2. Standard face / shoulder / menu / dpad / stick-click buttons (with optional profile overrides).
        let std_buttons = [
            ("a", Buttons::A, GamepadButton::South),
            ("b", Buttons::B, GamepadButton::East),
            ("x", Buttons::X, GamepadButton::West),
            ("y", Buttons::Y, GamepadButton::North),
            ("l1", Buttons::L1, GamepadButton::L1),
            ("r1", Buttons::R1, GamepadButton::R1),
            ("l3", Buttons::L3, GamepadButton::L3),
            ("r3", Buttons::R3, GamepadButton::R3),
            ("view", Buttons::VIEW, GamepadButton::View),
            ("menu", Buttons::MENU, GamepadButton::Menu),
            ("dpad-up", Buttons::DPAD_UP, GamepadButton::DpadUp),
            ("dpad-down", Buttons::DPAD_DOWN, GamepadButton::DpadDown),
            ("dpad-left", Buttons::DPAD_LEFT, GamepadButton::DpadLeft),
            ("dpad-right", Buttons::DPAD_RIGHT, GamepadButton::DpadRight),
        ];
        for (name, mask, default_btn) in std_buttons {
            if (name == "b" && suppress_b) || (matches!(name, "l1" | "r1") && suppress_shoulders) {
                continue;
            }
            if btns.has(mask) {
                if let Some(action) = profile.buttons.get(name) {
                    apply_action(action, &mut out);
                } else {
                    out.gamepad.buttons.insert(default_btn);
                }
            }
        }

        // Triggers: analog to gamepad, or digital override (e.g. kbm profile).
        if let Some(action) = profile.buttons.get("l2") {
            if state.trigger_left >= TRIGGER_DIGITAL_THRESHOLD
                || btns.has(Buttons::LEFT_TRIGGER_CLICK)
            {
                apply_action(action, &mut out);
            }
        } else {
            out.gamepad.trigger_left = state.trigger_left;
            if state.trigger_left >= TRIGGER_DIGITAL_THRESHOLD {
                out.gamepad.buttons.insert(GamepadButton::L2);
            }
        }
        if let Some(action) = profile.buttons.get("r2") {
            if state.trigger_right >= TRIGGER_DIGITAL_THRESHOLD
                || btns.has(Buttons::RIGHT_TRIGGER_CLICK)
            {
                apply_action(action, &mut out);
            }
        } else {
            out.gamepad.trigger_right = state.trigger_right;
            if state.trigger_right >= TRIGGER_DIGITAL_THRESHOLD {
                out.gamepad.buttons.insert(GamepadButton::R2);
            }
        }

        // 3. Rear grip paddles (L4, R4, L5, R5).
        if btns.has(Buttons::L4) {
            apply_action(&profile.paddles.l4, &mut out);
        }
        if btns.has(Buttons::R4) {
            apply_action(&profile.paddles.r4, &mut out);
        }
        if btns.has(Buttons::L5) {
            apply_action(&profile.paddles.l5, &mut out);
        }
        if btns.has(Buttons::R5) {
            apply_action(&profile.paddles.r5, &mut out);
        }

        // 4. Analog sticks.
        apply_stick(state.left_stick, profile.left_stick, true, &mut out);
        apply_stick(state.right_stick, profile.right_stick, false, &mut out);

        // 5. Dual trackpads (mouse/trackball, scroll wheel, D-pad, headless radial menu).
        let mut mouse_fx = 0.0f32;
        let mut mouse_fy = 0.0f32;
        self.process_trackpad(
            "left",
            HapticSide::Left,
            &state.left_pad,
            &profile.left_pad,
            dt,
            &mut mouse_fx,
            &mut mouse_fy,
            &mut out,
        );
        self.process_trackpad(
            "right",
            HapticSide::Right,
            &state.right_pad,
            &profile.right_pad,
            dt,
            &mut mouse_fx,
            &mut mouse_fy,
            &mut out,
        );

        // 6. Gyro / IMU (Grip Sense, stick touch, pad touch, trigger, or raw passthrough).
        if gyro_active(state, profile.gyro.activation) {
            match profile.gyro.mode {
                GyroMode::Off => {}
                GyroMode::Mouse => {
                    // SDL/Triton frame: gyro_rad_s[1] = yaw (horizontal), gyro_rad_s[0] = pitch (vertical).
                    let sx = if profile.gyro.invert_x { 1.0 } else { -1.0 };
                    let sy = if profile.gyro.invert_y { 1.0 } else { -1.0 };
                    mouse_fx += sx * state.imu.gyro_rad_s[1] * profile.gyro.sensitivity * dt;
                    mouse_fy += sy * state.imu.gyro_rad_s[0] * profile.gyro.sensitivity * dt;
                }
                GyroMode::RightStick => {
                    let sx = if profile.gyro.invert_x { 1.0 } else { -1.0 };
                    let sy = if profile.gyro.invert_y { -1.0 } else { 1.0 };
                    let dx = (sx * state.imu.gyro_rad_s[1] * profile.gyro.sensitivity * 40.0)
                        .clamp(-32767.0, 32767.0) as i32;
                    let dy = (sy * state.imu.gyro_rad_s[0] * profile.gyro.sensitivity * 40.0)
                        .clamp(-32767.0, 32767.0) as i32;
                    out.gamepad.right_stick.0 =
                        (i32::from(out.gamepad.right_stick.0) + dx).clamp(-32768, 32767) as i16;
                    out.gamepad.right_stick.1 =
                        (i32::from(out.gamepad.right_stick.1) + dy).clamp(-32768, 32767) as i16;
                }
                GyroMode::Passthrough => {
                    out.gamepad.imu = Some((state.imu.raw_accel, state.imu.raw_gyro));
                }
            }
        }

        // Accumulate sub-pixel mouse motion for smooth slow aim.
        self.mouse_rem_x += mouse_fx;
        self.mouse_rem_y += mouse_fy;
        out.mouse_dx = self.mouse_rem_x.trunc() as i32;
        out.mouse_dy = self.mouse_rem_y.trunc() as i32;
        self.mouse_rem_x -= out.mouse_dx as f32;
        self.mouse_rem_y -= out.mouse_dy as f32;

        out
    }

    #[allow(clippy::too_many_arguments)]
    fn process_trackpad(
        &mut self,
        pad_name: &'static str,
        side: HapticSide,
        pad: &crate::protocol::TrackpadState,
        config: &TrackpadConfig,
        dt: f32,
        mouse_fx: &mut f32,
        mouse_fy: &mut f32,
        out: &mut EngineOutput,
    ) {
        let tracker = match side {
            HapticSide::Left => &mut self.left_pad,
            HapticSide::Right | HapticSide::Both => &mut self.right_pad,
        };

        let click_edge = pad.clicked && !tracker.was_clicked;
        if click_edge && config.haptics {
            out.haptics.push((side, HapticCommand::Click, -4));
        }

        match &config.mode {
            TrackpadMode::Disabled => {}
            TrackpadMode::Mouse {
                sensitivity,
                trackball,
                friction,
                click,
            } => {
                if pad.touched {
                    if tracker.was_touched {
                        let dx = (pad.x - tracker.last_x) * sensitivity;
                        let dy = -(pad.y - tracker.last_y) * sensitivity;
                        *mouse_fx += dx;
                        *mouse_fy += dy;
                        let vx = dx / dt;
                        let vy = dy / dt;
                        tracker.vel_x = tracker.vel_x * 0.5 + vx * 0.5;
                        tracker.vel_y = tracker.vel_y * 0.5 + vy * 0.5;
                    } else {
                        tracker.vel_x = 0.0;
                        tracker.vel_y = 0.0;
                    }
                    tracker.last_x = pad.x;
                    tracker.last_y = pad.y;
                } else if *trackball {
                    let speed = (tracker.vel_x.powi(2) + tracker.vel_y.powi(2)).sqrt();
                    if speed > 15.0 {
                        *mouse_fx += tracker.vel_x * dt;
                        *mouse_fy += tracker.vel_y * dt;
                        let decay = (-friction * dt).exp();
                        tracker.vel_x *= decay;
                        tracker.vel_y *= decay;
                        if config.haptics {
                            tracker.coast_tick_accum += speed * dt;
                            if tracker.coast_tick_accum >= 45.0 {
                                tracker.coast_tick_accum = 0.0;
                                out.haptics.push((side, HapticCommand::Tick, -10));
                            }
                        }
                    } else {
                        tracker.vel_x = 0.0;
                        tracker.vel_y = 0.0;
                        tracker.coast_tick_accum = 0.0;
                    }
                }
                if pad.clicked {
                    apply_action(click, out);
                }
            }
            TrackpadMode::ScrollWheel { sensitivity, click } => {
                if pad.touched {
                    if tracker.was_touched {
                        tracker.scroll_accum += (pad.y - tracker.last_y) * sensitivity;
                        let ticks = tracker.scroll_accum.trunc() as i32;
                        if ticks != 0 {
                            out.scroll_v += ticks;
                            tracker.scroll_accum -= ticks as f32;
                            if config.haptics {
                                out.haptics.push((side, HapticCommand::Tick, -8));
                            }
                        }
                    }
                    tracker.last_x = pad.x;
                    tracker.last_y = pad.y;
                } else {
                    tracker.scroll_accum = 0.0;
                }
                if pad.clicked {
                    apply_action(click, out);
                }
            }
            TrackpadMode::Dpad { require_click } => {
                let active = if *require_click {
                    pad.clicked
                } else {
                    pad.touched
                };
                if active {
                    if pad.y > PAD_DEADZONE {
                        out.gamepad.buttons.insert(GamepadButton::DpadUp);
                    } else if pad.y < -PAD_DEADZONE {
                        out.gamepad.buttons.insert(GamepadButton::DpadDown);
                    }
                    if pad.x < -PAD_DEADZONE {
                        out.gamepad.buttons.insert(GamepadButton::DpadLeft);
                    } else if pad.x > PAD_DEADZONE {
                        out.gamepad.buttons.insert(GamepadButton::DpadRight);
                    }
                }
            }
            TrackpadMode::RadialMenu {
                slices,
                require_click,
            } => {
                if slices.is_empty() {
                    return;
                }
                let slice = if pad.touched {
                    radial_slice(pad.x, pad.y, slices.len())
                } else {
                    None
                };
                let visible = pad.touched;
                if visible != tracker.menu_visible || slice != tracker.active_slice {
                    if visible && slice.is_some() && slice != tracker.active_slice && config.haptics
                    {
                        out.haptics.push((side, HapticCommand::Tick, -6));
                    }
                    out.menu_updates.push(MenuUpdate {
                        pad: pad_name,
                        visible,
                        active_slice: slice.map_or(-1, |idx| idx as i32),
                        labels: slices.iter().map(|s| s.label.clone()).collect(),
                    });
                }
                let trigger = if *require_click {
                    pad.clicked
                } else {
                    !pad.touched && tracker.was_touched
                };
                let chosen = if *require_click {
                    slice
                } else {
                    tracker.active_slice
                };
                if trigger && let Some(idx) = chosen {
                    apply_action(&slices[idx].action, out);
                }
                tracker.active_slice = slice;
                tracker.menu_visible = visible;
            }
        }

        tracker.was_touched = pad.touched;
        tracker.was_clicked = pad.clicked;
    }
}

/// Compute radial menu slice index `0..count` clockwise from 12 o'clock,
/// returning `None` inside [`PAD_DEADZONE`].
pub fn radial_slice(x: f32, y: f32, count: usize) -> Option<usize> {
    if count == 0 || (x * x + y * y).sqrt() < PAD_DEADZONE {
        return None;
    }
    // Angle clockwise from +Y (12 o'clock) in [0, 2*PI).
    let mut angle = x.atan2(y);
    if angle < 0.0 {
        angle += 2.0 * PI;
    }
    let slice_width = (2.0 * PI) / (count as f32);
    // Center slice 0 directly at 12 o'clock.
    let shifted = (angle + slice_width / 2.0) % (2.0 * PI);
    Some(((shifted / slice_width).floor() as usize).min(count - 1))
}

fn gyro_active(state: &TritonState, activation: GyroActivation) -> bool {
    let b = state.buttons;
    match activation {
        GyroActivation::Always => true,
        GyroActivation::GripSense => {
            b.has(Buttons::LEFT_GRIP_TOUCH) || b.has(Buttons::RIGHT_GRIP_TOUCH)
        }
        GyroActivation::RightStickTouch => b.has(Buttons::RIGHT_STICK_TOUCH),
        GyroActivation::RightPadTouch => b.has(Buttons::RIGHT_PAD_TOUCH),
        GyroActivation::LeftTrigger => state.trigger_left >= TRIGGER_DIGITAL_THRESHOLD,
        GyroActivation::GripOrRightPad => {
            b.has(Buttons::LEFT_GRIP_TOUCH)
                || b.has(Buttons::RIGHT_GRIP_TOUCH)
                || b.has(Buttons::RIGHT_PAD_TOUCH)
        }
    }
}

fn apply_stick(stick: (i16, i16), mode: StickMode, is_left: bool, out: &mut EngineOutput) {
    match mode {
        StickMode::Disabled => {}
        StickMode::Gamepad => {
            // Invert Y to Linux evdev convention (negative = up, positive = down).
            let inverted_y = stick.1.saturating_neg();
            if is_left {
                out.gamepad.left_stick = (stick.0, inverted_y);
            } else {
                out.gamepad.right_stick = (stick.0, inverted_y);
            }
        }
        StickMode::Wasd => {
            if stick.1 > STICK_DIGITAL_THRESHOLD {
                apply_key("w", out);
            } else if stick.1 < -STICK_DIGITAL_THRESHOLD {
                apply_key("s", out);
            }
            if stick.0 < -STICK_DIGITAL_THRESHOLD {
                apply_key("a", out);
            } else if stick.0 > STICK_DIGITAL_THRESHOLD {
                apply_key("d", out);
            }
        }
        StickMode::Arrows => {
            if stick.1 > STICK_DIGITAL_THRESHOLD {
                apply_key("up", out);
            } else if stick.1 < -STICK_DIGITAL_THRESHOLD {
                apply_key("down", out);
            }
            if stick.0 < -STICK_DIGITAL_THRESHOLD {
                apply_key("left", out);
            } else if stick.0 > STICK_DIGITAL_THRESHOLD {
                apply_key("right", out);
            }
        }
    }
}

fn apply_key(name: &str, out: &mut EngineOutput) {
    if let Some(code) = crate::profile::key_code(name) {
        out.keys_held.insert(code);
    }
}

fn apply_action(action: &Action, out: &mut EngineOutput) {
    match action {
        Action::None => {}
        Action::Gamepad(btn) => {
            out.gamepad.buttons.insert(*btn);
        }
        Action::Key(name) => apply_key(name, out),
        Action::Mouse(btn) => {
            out.mouse_buttons.insert(*btn);
        }
        Action::System(kind) => out.system_actions.push(*kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ImuSample, TrackpadState};

    #[test]
    fn grip_sense_gates_gyro_to_mouse() {
        let profile = Profile::gamepad();
        let mut engine = MapperEngine::new();
        let mut state = TritonState {
            imu: ImuSample {
                gyro_rad_s: [0.5, -1.0, 0.0],
                ..Default::default()
            },
            ..Default::default()
        };

        let idle = engine.process(&state, &profile, 0.016);
        assert_eq!((idle.mouse_dx, idle.mouse_dy), (0, 0));

        state.buttons = Buttons(Buttons::RIGHT_GRIP_TOUCH);
        let active = engine.process(&state, &profile, 0.05);
        assert!(active.mouse_dx > 0, "yaw left moves pointer right");
        assert!(active.mouse_dy < 0, "pitch up moves pointer up");
    }

    #[test]
    fn trackpad_trackball_coasts_after_finger_lifts() {
        let profile = Profile::desktop();
        let mut engine = MapperEngine::new();

        let touch1 = TritonState {
            right_pad: TrackpadState {
                touched: true,
                x: 0.0,
                y: 0.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = engine.process(&touch1, &profile, 0.016);

        let touch2 = TritonState {
            right_pad: TrackpadState {
                touched: true,
                x: 0.25,
                y: 0.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let swipe = engine.process(&touch2, &profile, 0.016);
        assert!(swipe.mouse_dx > 50);

        let lifted = TritonState::default();
        let coast = engine.process(&lifted, &profile, 0.016);
        assert!(coast.mouse_dx > 0, "trackball continues coasting");
    }

    #[test]
    fn radial_menu_emits_updates_haptics_and_action_on_click() {
        let profile = Profile::kbm();
        let mut engine = MapperEngine::new();

        // Touch right slice (index 1 => key "2")
        let touch_right = TritonState {
            left_pad: TrackpadState {
                touched: true,
                clicked: true,
                x: 0.8,
                y: 0.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let out = engine.process(&touch_right, &profile, 0.016);
        assert_eq!(out.menu_updates.len(), 1);
        assert!(out.menu_updates[0].visible);
        assert_eq!(out.menu_updates[0].active_slice, 1);
        assert!(
            out.keys_held
                .contains(&crate::profile::key_code("2").unwrap())
        );
        assert!(!out.haptics.is_empty());

        // Lift finger -> menu closes
        let out2 = engine.process(&TritonState::default(), &profile, 0.016);
        assert_eq!(out2.menu_updates.len(), 1);
        assert!(!out2.menu_updates[0].visible);
    }

    #[test]
    fn steam_plus_b_emits_close_without_plain_guide_tap() {
        let profile = Profile::gamepad();
        let mut engine = MapperEngine::new();

        let hold_steam = TritonState {
            buttons: Buttons(Buttons::STEAM),
            ..Default::default()
        };
        assert!(
            engine
                .process(&hold_steam, &profile, 0.016)
                .system_actions
                .is_empty()
        );

        let chord = TritonState {
            buttons: Buttons(Buttons::STEAM | Buttons::B),
            ..Default::default()
        };
        let out = engine.process(&chord, &profile, 0.016);
        assert_eq!(out.system_actions, vec![SystemActionKind::Close]);
        assert!(!out.gamepad.buttons.contains(&GamepadButton::East));

        let release = TritonState::default();
        assert!(
            engine
                .process(&release, &profile, 0.016)
                .system_actions
                .is_empty(),
            "releasing Steam after a chord does not fire a plain Guide tap"
        );
    }

    #[test]
    fn qam_shoulder_chords_cycle_profiles_without_plain_quick_access_tap() {
        let profile = Profile::gamepad();
        let mut engine = MapperEngine::new();

        let hold_qam = TritonState {
            buttons: Buttons(Buttons::QAM),
            ..Default::default()
        };
        assert!(
            engine
                .process(&hold_qam, &profile, 0.016)
                .system_actions
                .is_empty()
        );

        let next = TritonState {
            buttons: Buttons(Buttons::QAM | Buttons::R1),
            ..Default::default()
        };
        let out = engine.process(&next, &profile, 0.016);
        assert_eq!(out.system_actions, vec![SystemActionKind::NextProfile]);
        assert!(!out.gamepad.buttons.contains(&GamepadButton::R1));

        let release = TritonState::default();
        assert!(
            engine
                .process(&release, &profile, 0.016)
                .system_actions
                .is_empty()
        );

        assert!(
            engine
                .process(&hold_qam, &profile, 0.016)
                .system_actions
                .is_empty()
        );
        assert_eq!(
            engine.process(&release, &profile, 0.016).system_actions,
            vec![SystemActionKind::QuickAccess]
        );
    }

    #[test]
    fn dualsense_gyro_profile_forwards_raw_imu() {
        let profile = Profile::dualsense_gyro();
        let mut engine = MapperEngine::new();
        let state = TritonState {
            imu: ImuSample {
                raw_accel: [100, 200, 300],
                raw_gyro: [-50, 60, -70],
                ..Default::default()
            },
            ..Default::default()
        };
        let out = engine.process(&state, &profile, 0.004);
        assert_eq!(out.gamepad.imu, Some(([100, 200, 300], [-50, 60, -70])));
    }
}
