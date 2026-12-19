//! Byte-accurate wire protocol for the 2026 Valve Steam Controller ("Triton").
//!
//! Layout and constants follow Valve's open-source SDL3 HIDAPI Triton driver
//! (`SDL_hidapi_steam_triton.c`, `controller_structs.h`, `controller_constants.h`).

use std::f32::consts::PI;

pub const VALVE_VID: u16 = 0x28DE;
pub const PID_TRITON_USB: u16 = 0x1302;
pub const PID_TRITON_BLE: u16 = 0x1303;
pub const PID_PROTEUS_DONGLE: u16 = 0x1304;
pub const PID_NEREID_DONGLE: u16 = 0x1305;

/// USB interface range on Proteus/Nereid wireless pucks corresponding to slots 0..4.
pub const DONGLE_INTERFACE_MIN: u8 = 2;
pub const DONGLE_INTERFACE_MAX: u8 = 5;

/// Hardware lizard-mode watchdog resets after ~5s; refresh every 3s.
pub const MAINTENANCE_INTERVAL_MS: u64 = 3000;
/// Hardware rumble safety timeout is ~50ms; resend active rumble every 40ms.
pub const RUMBLE_RESEND_INTERVAL_MS: u64 = 40;

pub const FEATURE_REPORT_BYTES: usize = 64;
const ID_SET_SETTINGS_VALUES: u8 = 0x87;
const SETTING_LIZARD_MODE: u8 = 9;
const LIZARD_MODE_OFF: u16 = 0;
const SETTING_IMU_MODE: u8 = 48;
const SETTING_GYRO_MODE_OFF: u16 = 0x0000;
const SETTING_GYRO_MODE_SEND_RAW_ACCEL: u16 = 0x0008;
const SETTING_GYRO_MODE_SEND_RAW_GYRO: u16 = 0x0010;

pub const ID_TRITON_CONTROLLER_STATE: u8 = 0x42;
pub const ID_TRITON_BATTERY_STATUS: u8 = 0x43;
pub const ID_TRITON_CONTROLLER_STATE_BLE: u8 = 0x45;
pub const ID_TRITON_WIRELESS_STATUS_X: u8 = 0x46;
pub const ID_TRITON_CONTROLLER_STATE_TIMESTAMP: u8 = 0x47;
pub const ID_TRITON_WIRELESS_STATUS: u8 = 0x79;

pub const ID_OUT_REPORT_HAPTIC_RUMBLE: u8 = 0x80;
pub const ID_OUT_REPORT_HAPTIC_PULSE: u8 = 0x81;
pub const ID_OUT_REPORT_HAPTIC_COMMAND: u8 = 0x82;

const STANDARD_GRAVITY: f32 = 9.80665;

pub fn is_dongle_pid(pid: u16) -> bool {
    matches!(pid, PID_PROTEUS_DONGLE | PID_NEREID_DONGLE)
}

pub fn is_supported_device(vid: u16, pid: u16) -> bool {
    vid == VALVE_VID
        && matches!(
            pid,
            PID_TRITON_USB | PID_TRITON_BLE | PID_PROTEUS_DONGLE | PID_NEREID_DONGLE
        )
}

/// 32-bit Triton button and capacitive touch bitmask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons(pub u32);

impl Buttons {
    pub const A: u32 = 0x0000_0001;
    pub const B: u32 = 0x0000_0002;
    pub const X: u32 = 0x0000_0004;
    pub const Y: u32 = 0x0000_0008;

    pub const QAM: u32 = 0x0000_0010;
    pub const R3: u32 = 0x0000_0020;
    pub const VIEW: u32 = 0x0000_0040;
    pub const R4: u32 = 0x0000_0080;

    pub const R5: u32 = 0x0000_0100;
    pub const R1: u32 = 0x0000_0200;
    pub const DPAD_DOWN: u32 = 0x0000_0400;
    pub const DPAD_RIGHT: u32 = 0x0000_0800;

    pub const DPAD_LEFT: u32 = 0x0000_1000;
    pub const DPAD_UP: u32 = 0x0000_2000;
    pub const MENU: u32 = 0x0000_4000;
    pub const L3: u32 = 0x0000_8000;

    pub const STEAM: u32 = 0x0001_0000;
    pub const L4: u32 = 0x0002_0000;
    pub const L5: u32 = 0x0004_0000;
    pub const L1: u32 = 0x0008_0000;

    pub const RIGHT_STICK_TOUCH: u32 = 0x0010_0000;
    pub const RIGHT_PAD_TOUCH: u32 = 0x0020_0000;
    pub const RIGHT_PAD_CLICK: u32 = 0x0040_0000;
    pub const RIGHT_TRIGGER_CLICK: u32 = 0x0080_0000;

    pub const LEFT_STICK_TOUCH: u32 = 0x0100_0000;
    pub const LEFT_PAD_TOUCH: u32 = 0x0200_0000;
    pub const LEFT_PAD_CLICK: u32 = 0x0400_0000;
    pub const LEFT_TRIGGER_CLICK: u32 = 0x0800_0000;

    pub const RIGHT_GRIP_TOUCH: u32 = 0x1000_0000;
    pub const LEFT_GRIP_TOUCH: u32 = 0x2000_0000;

    #[inline]
    pub fn has(self, mask: u32) -> bool {
        (self.0 & mask) != 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrackpadState {
    pub touched: bool,
    pub clicked: bool,
    /// Raw signed X coordinate (-32768..=32767, right positive).
    pub raw_x: i16,
    /// Raw signed Y coordinate (-32768..=32767, up positive).
    pub raw_y: i16,
    /// Normalized X in `[-1.0, 1.0]` (right positive).
    pub x: f32,
    /// Normalized Y in `[-1.0, 1.0]` (up positive).
    pub y: f32,
    /// Normalized touch pressure in `[0.0, 1.0+]`.
    pub pressure: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImuSample {
    /// Monotonic microsecond timestamp (or 32us-scaled tick for 0x47 packets).
    pub timestamp_us: u32,
    /// Angular velocity in rad/s (SDL coordinate frame: pitch, yaw, roll).
    pub gyro_rad_s: [f32; 3],
    /// Linear acceleration in m/s^2 (SDL coordinate frame).
    pub accel_m_s2: [f32; 3],
    /// Raw hardware gyro values (`[x, y, z]`).
    pub raw_gyro: [i16; 3],
    /// Raw hardware accel values (`[x, y, z]`).
    pub raw_accel: [i16; 3],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TritonState {
    pub seq_num: u8,
    pub buttons: Buttons,
    /// Trigger values in `[0, 32767]`.
    pub trigger_left: u16,
    pub trigger_right: u16,
    /// Stick values in `[-32768, 32767]` (Y up-positive from hardware).
    pub left_stick: (i16, i16),
    pub right_stick: (i16, i16),
    pub left_pad: TrackpadState,
    pub right_pad: TrackpadState,
    pub imu: ImuSample,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeState {
    Reset,
    Discharging,
    Charging,
    SrcValidate,
    ChargingDone,
    Unknown(u8),
}

impl From<u8> for ChargeState {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::Reset,
            1 => Self::Discharging,
            2 => Self::Charging,
            3 => Self::SrcValidate,
            4 => Self::ChargingDone,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryStatus {
    pub charge_state: ChargeState,
    pub level: u8,
    pub battery_mv: u16,
}

impl BatteryStatus {
    pub fn is_charging(self) -> bool {
        matches!(self.charge_state, ChargeState::Charging)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WirelessEvent {
    Disconnected,
    Connected,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParsedPacket {
    State(TritonState),
    Battery(BatteryStatus),
    Wireless(WirelessEvent),
    Unknown(u8),
}

#[inline]
fn le_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

#[inline]
fn le_i16(bytes: &[u8], offset: usize) -> i16 {
    i16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

#[inline]
fn le_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn parse_imu(bytes: &[u8], offset: usize, timestamp_us: u32) -> ImuSample {
    let ax = le_i16(bytes, offset);
    let ay = le_i16(bytes, offset + 2);
    let az = le_i16(bytes, offset + 4);
    let gx = le_i16(bytes, offset + 6);
    let gy = le_i16(bytes, offset + 8);
    let gz = le_i16(bytes, offset + 10);

    let gyro_scale = (2000.0 * (PI / 180.0)) / 32768.0;
    let accel_scale = (2.0 * STANDARD_GRAVITY) / 32768.0;

    ImuSample {
        timestamp_us,
        gyro_rad_s: [
            gx as f32 * gyro_scale,
            gz as f32 * gyro_scale,
            -(gy as f32) * gyro_scale,
        ],
        accel_m_s2: [
            ax as f32 * accel_scale,
            az as f32 * accel_scale,
            -(ay as f32) * accel_scale,
        ],
        raw_gyro: [gx, gy, gz],
        raw_accel: [ax, ay, az],
    }
}

fn parse_pad(
    buttons: Buttons,
    touch_mask: u32,
    click_mask: u32,
    raw_x: i16,
    raw_y: i16,
    pressure: u16,
) -> TrackpadState {
    TrackpadState {
        touched: buttons.has(touch_mask),
        clicked: buttons.has(click_mask),
        raw_x,
        raw_y,
        x: (raw_x as f32) / 32768.0,
        y: (raw_y as f32) / 32768.0,
        pressure: (pressure as f32) / 32768.0,
    }
}

/// Parse a raw Triton HID input report (byte 0 = report ID).
pub fn parse_packet(packet: &[u8]) -> Option<ParsedPacket> {
    let &report_id = packet.first()?;
    let body = &packet[1..];
    match report_id {
        ID_TRITON_CONTROLLER_STATE | ID_TRITON_CONTROLLER_STATE_BLE => {
            // TritonMTUNoQuat_t = 45 bytes
            if body.len() < 45 {
                return None;
            }
            let seq_num = body[0];
            let buttons = Buttons(le_u32(body, 1));
            let trigger_left = le_i16(body, 5).max(0) as u16;
            let trigger_right = le_i16(body, 7).max(0) as u16;
            let left_stick = (le_i16(body, 9), le_i16(body, 11));
            let right_stick = (le_i16(body, 13), le_i16(body, 15));
            let left_pad = parse_pad(
                buttons,
                Buttons::LEFT_PAD_TOUCH,
                Buttons::LEFT_PAD_CLICK,
                le_i16(body, 17),
                le_i16(body, 19),
                le_u16(body, 21),
            );
            let right_pad = parse_pad(
                buttons,
                Buttons::RIGHT_PAD_TOUCH,
                Buttons::RIGHT_PAD_CLICK,
                le_i16(body, 23),
                le_i16(body, 25),
                le_u16(body, 27),
            );
            let imu_ts = le_u32(body, 29);
            let imu = parse_imu(body, 33, imu_ts);
            Some(ParsedPacket::State(TritonState {
                seq_num,
                buttons,
                trigger_left,
                trigger_right,
                left_stick,
                right_stick,
                left_pad,
                right_pad,
                imu,
            }))
        }
        ID_TRITON_CONTROLLER_STATE_TIMESTAMP => {
            // TritonMTUNoQuat32TS_t = 45 bytes (2-byte trackpad ts + 2-byte IMU ts in 32us units)
            if body.len() < 45 {
                return None;
            }
            let seq_num = body[0];
            let buttons = Buttons(le_u32(body, 1));
            let trigger_left = le_i16(body, 5).max(0) as u16;
            let trigger_right = le_i16(body, 7).max(0) as u16;
            let left_stick = (le_i16(body, 9), le_i16(body, 11));
            let right_stick = (le_i16(body, 13), le_i16(body, 15));
            // bytes 17..19 = unTrackpadTimestamp
            let left_pad = parse_pad(
                buttons,
                Buttons::LEFT_PAD_TOUCH,
                Buttons::LEFT_PAD_CLICK,
                le_i16(body, 19),
                le_i16(body, 21),
                le_u16(body, 23),
            );
            let right_pad = parse_pad(
                buttons,
                Buttons::RIGHT_PAD_TOUCH,
                Buttons::RIGHT_PAD_CLICK,
                le_i16(body, 25),
                le_i16(body, 27),
                le_u16(body, 29),
            );
            let imu_ts_us = u32::from(le_u16(body, 31)) * 32;
            let imu = parse_imu(body, 33, imu_ts_us);
            Some(ParsedPacket::State(TritonState {
                seq_num,
                buttons,
                trigger_left,
                trigger_right,
                left_stick,
                right_stick,
                left_pad,
                right_pad,
                imu,
            }))
        }
        ID_TRITON_BATTERY_STATUS => {
            if body.len() < 14 {
                return None;
            }
            Some(ParsedPacket::Battery(BatteryStatus {
                charge_state: ChargeState::from(body[0]),
                level: body[1],
                battery_mv: le_u16(body, 2),
            }))
        }
        ID_TRITON_WIRELESS_STATUS | ID_TRITON_WIRELESS_STATUS_X => {
            let &state = body.first()?;
            match state {
                1 => Some(ParsedPacket::Wireless(WirelessEvent::Disconnected)),
                2 => Some(ParsedPacket::Wireless(WirelessEvent::Connected)),
                _ => Some(ParsedPacket::Unknown(report_id)),
            }
        }
        other => Some(ParsedPacket::Unknown(other)),
    }
}

/// Build the 64-byte feature report that disables lizard mode and configures
/// raw IMU streaming. Must be refreshed every [`MAINTENANCE_INTERVAL_MS`].
pub fn build_maintenance_feature_report(enable_imu: bool) -> [u8; FEATURE_REPORT_BYTES] {
    let mut buf = [0u8; FEATURE_REPORT_BYTES];
    buf[0] = 0x01; // HID feature report ID
    buf[1] = ID_SET_SETTINGS_VALUES;
    buf[2] = 6; // 2 * sizeof(ControllerSetting)
    // Setting 0: lizard mode off
    buf[3] = SETTING_LIZARD_MODE;
    let lizard = LIZARD_MODE_OFF.to_le_bytes();
    buf[4] = lizard[0];
    buf[5] = lizard[1];
    // Setting 1: IMU mode
    buf[6] = SETTING_IMU_MODE;
    let imu_mode = if enable_imu {
        SETTING_GYRO_MODE_SEND_RAW_ACCEL | SETTING_GYRO_MODE_SEND_RAW_GYRO
    } else {
        SETTING_GYRO_MODE_OFF
    };
    let imu_bytes = imu_mode.to_le_bytes();
    buf[7] = imu_bytes[0];
    buf[8] = imu_bytes[1];
    buf
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HapticSide {
    Left = 1,
    Right = 2,
    Both = 3,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HapticCommand {
    Off = 0,
    Tick = 1,
    Click = 2,
}

/// Build the 10-byte Triton grip rumble output report (`0x80`).
pub fn build_haptic_rumble(left_speed: u16, right_speed: u16) -> [u8; 10] {
    let mut buf = [0u8; 10];
    buf[0] = ID_OUT_REPORT_HAPTIC_RUMBLE;
    buf[1] = 0; // type
    // intensity = 0 (bytes 2..4)
    let left = left_speed.to_le_bytes();
    buf[4] = left[0];
    buf[5] = left[1];
    buf[6] = 0; // left gain
    let right = right_speed.to_le_bytes();
    buf[7] = right[0];
    buf[8] = right[1];
    buf[9] = 0; // right gain
    buf
}

/// Build the 4-byte Triton trackpad haptic command report (`0x82`, tick/click).
pub fn build_haptic_command(side: HapticSide, cmd: HapticCommand, gain_db: i8) -> [u8; 4] {
    [
        ID_OUT_REPORT_HAPTIC_COMMAND,
        side as u8,
        cmd as u8,
        gain_db as u8,
    ]
}

/// Build the 8-byte Triton haptic pulse report (`0x81`).
pub fn build_haptic_pulse(side: HapticSide, on_us: u16, off_us: u16, repeat_count: u16) -> [u8; 8] {
    let mut buf = [0u8; 8];
    buf[0] = ID_OUT_REPORT_HAPTIC_PULSE;
    buf[1] = side as u8;
    buf[2..4].copy_from_slice(&on_us.to_le_bytes());
    buf[4..6].copy_from_slice(&off_us.to_le_bytes());
    buf[6..8].copy_from_slice(&repeat_count.to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timestamped_triton_0x47_state_packet() {
        let mut pkt = [0u8; 46];
        pkt[0] = ID_TRITON_CONTROLLER_STATE_TIMESTAMP;
        pkt[1] = 7; // seq
        let btns = Buttons::A | Buttons::L4 | Buttons::RIGHT_GRIP_TOUCH | Buttons::RIGHT_PAD_TOUCH;
        pkt[2..6].copy_from_slice(&btns.to_le_bytes());
        pkt[6..8].copy_from_slice(&16384i16.to_le_bytes()); // trig L
        pkt[8..10].copy_from_slice(&32767i16.to_le_bytes()); // trig R
        pkt[10..12].copy_from_slice(&(-12000i16).to_le_bytes()); // LS X
        pkt[12..14].copy_from_slice(&24000i16.to_le_bytes()); // LS Y
        pkt[26..28].copy_from_slice(&16384i16.to_le_bytes()); // RP X
        pkt[28..30].copy_from_slice(&(-16384i16).to_le_bytes()); // RP Y
        pkt[30..32].copy_from_slice(&16384u16.to_le_bytes()); // RP pressure
        pkt[32..34].copy_from_slice(&100u16.to_le_bytes()); // IMU ts (100 * 32 = 3200us)
        pkt[40..42].copy_from_slice(&16384i16.to_le_bytes()); // gyro X (~1000 deg/s)

        let Some(ParsedPacket::State(state)) = parse_packet(&pkt) else {
            panic!("expected State packet");
        };
        assert_eq!(state.seq_num, 7);
        assert!(state.buttons.has(Buttons::A));
        assert!(state.buttons.has(Buttons::L4));
        assert!(state.buttons.has(Buttons::RIGHT_GRIP_TOUCH));
        assert_eq!(state.trigger_left, 16384);
        assert_eq!(state.trigger_right, 32767);
        assert_eq!(state.left_stick, (-12000, 24000));
        assert!(state.right_pad.touched);
        assert!((state.right_pad.x - 0.5).abs() < 1e-4);
        assert!((state.right_pad.y + 0.5).abs() < 1e-4);
        assert!((state.right_pad.pressure - 0.5).abs() < 1e-4);
        assert_eq!(state.imu.timestamp_us, 3200);
        let expected_rad_s = 1000.0 * PI / 180.0;
        assert!((state.imu.gyro_rad_s[0] - expected_rad_s).abs() < 1e-3);
    }

    #[test]
    fn parses_battery_and_wireless_packets() {
        let mut batt = [0u8; 15];
        batt[0] = ID_TRITON_BATTERY_STATUS;
        batt[1] = 2; // Charging
        batt[2] = 84;
        batt[3..5].copy_from_slice(&4050u16.to_le_bytes());
        assert_eq!(
            parse_packet(&batt),
            Some(ParsedPacket::Battery(BatteryStatus {
                charge_state: ChargeState::Charging,
                level: 84,
                battery_mv: 4050,
            }))
        );
        assert_eq!(
            parse_packet(&[ID_TRITON_WIRELESS_STATUS, 2]),
            Some(ParsedPacket::Wireless(WirelessEvent::Connected))
        );
        assert_eq!(
            parse_packet(&[ID_TRITON_WIRELESS_STATUS_X, 1]),
            Some(ParsedPacket::Wireless(WirelessEvent::Disconnected))
        );
    }

    #[test]
    fn builds_maintenance_and_haptic_reports() {
        let feat = build_maintenance_feature_report(true);
        assert_eq!(feat[0], 0x01);
        assert_eq!(feat[1], 0x87);
        assert_eq!(feat[2], 6);
        assert_eq!(feat[3], 9);
        assert_eq!(u16::from_le_bytes([feat[4], feat[5]]), 0);
        assert_eq!(feat[6], 48);
        assert_eq!(u16::from_le_bytes([feat[7], feat[8]]), 0x0018);

        let rumble = build_haptic_rumble(0x1234, 0xABCD);
        assert_eq!(rumble[0], 0x80);
        assert_eq!(u16::from_le_bytes([rumble[4], rumble[5]]), 0x1234);
        assert_eq!(u16::from_le_bytes([rumble[7], rumble[8]]), 0xABCD);

        let tick = build_haptic_command(HapticSide::Right, HapticCommand::Tick, -6);
        assert_eq!(tick, [0x82, 2, 1, (-6i8) as u8]);
    }
}
