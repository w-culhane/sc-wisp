//! Minimal, safe Linux `/dev/uinput` virtual device emitter supporting:
//! - Virtual Xbox 360 gamepad (universal XInput + `FF_RUMBLE`)
//! - Virtual DualSense gamepad + sibling `INPUT_PROP_ACCELEROMETER` IMU node
//! - Composite Virtual Mouse + Keyboard (works natively on Wayland via `libinput`)

use std::collections::{BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

use anyhow::{Context, Result};

use crate::engine::{EngineOutput, GamepadFrame};
use crate::profile::{GamepadButton, MouseButton, VirtualGamepadKind};

const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;
const UI_DEV_SETUP: libc::c_ulong = 0x405C_5503;
const UI_ABS_SETUP: libc::c_ulong = 0x401C_5504;
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_RELBIT: libc::c_ulong = 0x4004_5566;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_SET_FFBIT: libc::c_ulong = 0x4004_556B;
const UI_SET_PROPBIT: libc::c_ulong = 0x4004_556E;
const UI_BEGIN_FF_UPLOAD: libc::c_ulong = 0xC068_55C8;
const UI_END_FF_UPLOAD: libc::c_ulong = 0x4068_55C9;
const UI_BEGIN_FF_ERASE: libc::c_ulong = 0xC00C_55CA;
const UI_END_FF_ERASE: libc::c_ulong = 0x400C_55CB;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const EV_FF: u16 = 0x15;
const EV_UINPUT: u16 = 0x0101;

const SYN_REPORT: u16 = 0;
const UI_FF_UPLOAD: u16 = 1;
const UI_FF_ERASE: u16 = 2;
const FF_RUMBLE: u16 = 0x50;
const INPUT_PROP_ACCELEROMETER: i32 = 0x06;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_WHEEL: u16 = 0x08;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;

const BTN_SOUTH: u16 = 0x130;
const BTN_EAST: u16 = 0x131;
const BTN_NORTH: u16 = 0x133;
const BTN_WEST: u16 = 0x134;
const BTN_TL: u16 = 0x136;
const BTN_TR: u16 = 0x137;
const BTN_TL2: u16 = 0x138;
const BTN_TR2: u16 = 0x139;
const BTN_SELECT: u16 = 0x13A;
const BTN_START: u16 = 0x13B;
const BTN_THUMBL: u16 = 0x13D;
const BTN_THUMBR: u16 = 0x13E;

const BUS_USB: u16 = 0x03;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputAbsinfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: InputAbsinfo,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputEvent {
    tv_sec: libc::time_t,
    tv_usec: libc::suseconds_t,
    type_: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FfEffect {
    type_: u16,
    id: i16,
    direction: u16,
    _trigger_and_replay: [u8; 10],
    /// Union payload (32 bytes): for `FF_RUMBLE`, bytes 0..2 = strong, 2..4 = weak.
    u: [u8; 32],
}

impl Default for FfEffect {
    fn default() -> Self {
        Self {
            type_: 0,
            id: -1,
            direction: 0,
            _trigger_and_replay: [0; 10],
            u: [0; 32],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UinputFfUpload {
    request_id: u32,
    retval: i32,
    effect: FfEffect,
    old: FfEffect,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UinputFfErase {
    request_id: u32,
    retval: i32,
    effect_id: u32,
}

struct RawUinput {
    file: File,
}

impl RawUinput {
    fn open() -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open("/dev/uinput")
            .context("Failed to open /dev/uinput (check udev rules and uinput kernel module)")?;
        Ok(Self { file })
    }

    fn set_bit(&self, ioctl: libc::c_ulong, bit: i32) -> Result<()> {
        let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), ioctl, bit) };
        if rc < 0 {
            return Err(io::Error::last_os_error()).context("uinput set_bit ioctl failed");
        }
        Ok(())
    }

    fn setup_abs(
        &self,
        code: u16,
        minimum: i32,
        maximum: i32,
        flat: i32,
        resolution: i32,
    ) -> Result<()> {
        self.set_bit(UI_SET_ABSBIT, i32::from(code))?;
        let setup = UinputAbsSetup {
            code,
            _pad: 0,
            absinfo: InputAbsinfo {
                value: 0,
                minimum,
                maximum,
                fuzz: 0,
                flat,
                resolution,
            },
        };
        let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), UI_ABS_SETUP, &setup) };
        if rc < 0 {
            return Err(io::Error::last_os_error()).context("UI_ABS_SETUP failed");
        }
        Ok(())
    }

    fn create(&self, name: &str, id: InputId, ff_effects_max: u32) -> Result<()> {
        let mut name_buf = [0u8; 80];
        let bytes = name.as_bytes();
        let len = bytes.len().min(79);
        name_buf[..len].copy_from_slice(&bytes[..len]);
        let setup = UinputSetup {
            id,
            name: name_buf,
            ff_effects_max,
        };
        let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_SETUP, &setup) };
        if rc < 0 {
            return Err(io::Error::last_os_error()).context("UI_DEV_SETUP failed");
        }
        let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_CREATE) };
        if rc < 0 {
            return Err(io::Error::last_os_error()).context("UI_DEV_CREATE failed");
        }
        Ok(())
    }

    fn emit_batch(&mut self, events: &[(u16, u16, i32)]) -> io::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(events.len() + 1);
        for &(type_, code, value) in events {
            raw.push(InputEvent {
                tv_sec: 0,
                tv_usec: 0,
                type_,
                code,
                value,
            });
        }
        raw.push(InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_: EV_SYN,
            code: SYN_REPORT,
            value: 0,
        });
        let byte_len = std::mem::size_of_val(raw.as_slice());
        let bytes = unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), byte_len) };
        self.file.write_all(bytes)
    }

    fn read_event(&mut self) -> io::Result<Option<InputEvent>> {
        let mut ev = InputEvent::default();
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(
                (&mut ev as *mut InputEvent).cast::<u8>(),
                std::mem::size_of::<InputEvent>(),
            )
        };
        match self.file.read(bytes) {
            Ok(n) if n == bytes.len() => Ok(Some(ev)),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl Drop for RawUinput {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY);
        }
    }
}

/// Active virtual output set owned by a controller slot.
pub struct VirtualOutput {
    gamepad_kind: VirtualGamepadKind,
    gamepad: Option<RawUinput>,
    imu: Option<RawUinput>,
    kbm: RawUinput,
    prev_gamepad_buttons: BTreeSet<GamepadButton>,
    prev_mouse_buttons: BTreeSet<MouseButton>,
    prev_keys: BTreeSet<u16>,
    ff_effects: HashMap<i16, (u16, u16)>,
    active_rumble: (u16, u16),
}

impl VirtualOutput {
    pub fn new(kind: VirtualGamepadKind, slot: u8) -> Result<Self> {
        let kbm = create_kbm(slot)?;
        let (gamepad, imu) = create_gamepad(kind, slot)?;
        Ok(Self {
            gamepad_kind: kind,
            gamepad,
            imu,
            kbm,
            prev_gamepad_buttons: BTreeSet::new(),
            prev_mouse_buttons: BTreeSet::new(),
            prev_keys: BTreeSet::new(),
            ff_effects: HashMap::new(),
            active_rumble: (0, 0),
        })
    }

    pub fn gamepad_kind(&self) -> VirtualGamepadKind {
        self.gamepad_kind
    }

    pub fn reconfigure_gamepad(&mut self, kind: VirtualGamepadKind, slot: u8) -> Result<()> {
        if self.gamepad_kind == kind {
            return Ok(());
        }
        self.gamepad = None;
        self.imu = None;
        self.prev_gamepad_buttons.clear();
        self.ff_effects.clear();
        self.active_rumble = (0, 0);
        let (gamepad, imu) = create_gamepad(kind, slot)?;
        self.gamepad = gamepad;
        self.imu = imu;
        self.gamepad_kind = kind;
        Ok(())
    }

    /// Emit all translated events from one engine tick.
    pub fn emit(&mut self, out: &EngineOutput) -> io::Result<()> {
        self.emit_gamepad(&out.gamepad)?;
        self.emit_kbm(out)?;
        Ok(())
    }

    /// Release all held virtual keys/buttons (e.g. on profile switch or disconnect).
    pub fn release_all(&mut self) {
        let _ = self.emit(&EngineOutput::default());
    }

    /// Poll pending `uinput` force-feedback upload/erase/play events and return
    /// the current `(left_low_freq, right_high_freq)` rumble speeds.
    pub fn poll_rumble(&mut self) -> (u16, u16) {
        let Some(pad) = &mut self.gamepad else {
            return (0, 0);
        };
        while let Ok(Some(ev)) = pad.read_event() {
            match ev.type_ {
                EV_UINPUT if ev.code == UI_FF_UPLOAD => {
                    let mut upload = UinputFfUpload {
                        request_id: ev.value as u32,
                        ..Default::default()
                    };
                    let fd = pad.file.as_raw_fd();
                    if unsafe { libc::ioctl(fd, UI_BEGIN_FF_UPLOAD, &mut upload) } == 0 {
                        if upload.effect.type_ == FF_RUMBLE {
                            let strong =
                                u16::from_ne_bytes([upload.effect.u[0], upload.effect.u[1]]);
                            let weak = u16::from_ne_bytes([upload.effect.u[2], upload.effect.u[3]]);
                            self.ff_effects.insert(upload.effect.id, (strong, weak));
                        }
                        upload.retval = 0;
                        unsafe {
                            let _ = libc::ioctl(fd, UI_END_FF_UPLOAD, &upload);
                        }
                    }
                }
                EV_UINPUT if ev.code == UI_FF_ERASE => {
                    let mut erase = UinputFfErase {
                        request_id: ev.value as u32,
                        ..Default::default()
                    };
                    let fd = pad.file.as_raw_fd();
                    if unsafe { libc::ioctl(fd, UI_BEGIN_FF_ERASE, &mut erase) } == 0 {
                        self.ff_effects.remove(&(erase.effect_id as i16));
                        erase.retval = 0;
                        unsafe {
                            let _ = libc::ioctl(fd, UI_END_FF_ERASE, &erase);
                        }
                    }
                }
                EV_FF => {
                    if ev.value > 0 {
                        if let Some(&speeds) = self.ff_effects.get(&(ev.code as i16)) {
                            self.active_rumble = speeds;
                        }
                    } else {
                        self.active_rumble = (0, 0);
                    }
                }
                _ => {}
            }
        }
        self.active_rumble
    }

    fn emit_gamepad(&mut self, frame: &GamepadFrame) -> io::Result<()> {
        if let Some(pad) = &mut self.gamepad {
            let mut events = Vec::with_capacity(24);
            for btn in self.prev_gamepad_buttons.difference(&frame.buttons) {
                if let Some(code) = gamepad_button_code(*btn) {
                    events.push((EV_KEY, code, 0));
                }
            }
            for btn in frame.buttons.difference(&self.prev_gamepad_buttons) {
                if let Some(code) = gamepad_button_code(*btn) {
                    events.push((EV_KEY, code, 1));
                }
            }
            let hat_x = i32::from(frame.buttons.contains(&GamepadButton::DpadRight))
                - i32::from(frame.buttons.contains(&GamepadButton::DpadLeft));
            let hat_y = i32::from(frame.buttons.contains(&GamepadButton::DpadDown))
                - i32::from(frame.buttons.contains(&GamepadButton::DpadUp));
            events.push((EV_ABS, ABS_HAT0X, hat_x));
            events.push((EV_ABS, ABS_HAT0Y, hat_y));
            events.push((EV_ABS, ABS_X, i32::from(frame.left_stick.0)));
            events.push((EV_ABS, ABS_Y, i32::from(frame.left_stick.1)));
            events.push((EV_ABS, ABS_RX, i32::from(frame.right_stick.0)));
            events.push((EV_ABS, ABS_RY, i32::from(frame.right_stick.1)));
            events.push((EV_ABS, ABS_Z, i32::from(frame.trigger_left >> 7)));
            events.push((EV_ABS, ABS_RZ, i32::from(frame.trigger_right >> 7)));
            pad.emit_batch(&events)?;
            self.prev_gamepad_buttons = frame.buttons.clone();
        }

        if let (Some(imu_dev), Some((accel, gyro))) = (&mut self.imu, frame.imu) {
            imu_dev.emit_batch(&[
                (EV_ABS, ABS_X, i32::from(accel[0])),
                (EV_ABS, ABS_Y, i32::from(accel[1])),
                (EV_ABS, ABS_Z, i32::from(accel[2])),
                (EV_ABS, ABS_RX, i32::from(gyro[0])),
                (EV_ABS, ABS_RY, i32::from(gyro[1])),
                (EV_ABS, ABS_RZ, i32::from(gyro[2])),
            ])?;
        }
        Ok(())
    }

    fn emit_kbm(&mut self, out: &EngineOutput) -> io::Result<()> {
        let mut events = Vec::new();
        if out.mouse_dx != 0 {
            events.push((EV_REL, REL_X, out.mouse_dx));
        }
        if out.mouse_dy != 0 {
            events.push((EV_REL, REL_Y, out.mouse_dy));
        }
        if out.scroll_v != 0 {
            events.push((EV_REL, REL_WHEEL, out.scroll_v));
        }
        for btn in self.prev_mouse_buttons.difference(&out.mouse_buttons) {
            events.push((EV_KEY, mouse_button_code(*btn), 0));
        }
        for btn in out.mouse_buttons.difference(&self.prev_mouse_buttons) {
            events.push((EV_KEY, mouse_button_code(*btn), 1));
        }
        for &key in self.prev_keys.difference(&out.keys_held) {
            events.push((EV_KEY, key, 0));
        }
        for &key in out.keys_held.difference(&self.prev_keys) {
            events.push((EV_KEY, key, 1));
        }
        if !events.is_empty() {
            self.kbm.emit_batch(&events)?;
        }
        self.prev_mouse_buttons = out.mouse_buttons.clone();
        self.prev_keys = out.keys_held.clone();
        Ok(())
    }
}

fn gamepad_button_code(btn: GamepadButton) -> Option<u16> {
    Some(match btn {
        GamepadButton::South => BTN_SOUTH,
        GamepadButton::East => BTN_EAST,
        GamepadButton::West => BTN_WEST,
        GamepadButton::North => BTN_NORTH,
        GamepadButton::L1 => BTN_TL,
        GamepadButton::R1 => BTN_TR,
        GamepadButton::L2 => BTN_TL2,
        GamepadButton::R2 => BTN_TR2,
        GamepadButton::L3 => BTN_THUMBL,
        GamepadButton::R3 => BTN_THUMBR,
        GamepadButton::View => BTN_SELECT,
        GamepadButton::Menu => BTN_START,
        GamepadButton::DpadUp
        | GamepadButton::DpadDown
        | GamepadButton::DpadLeft
        | GamepadButton::DpadRight => return None,
    })
}

fn mouse_button_code(btn: MouseButton) -> u16 {
    match btn {
        MouseButton::Left => BTN_LEFT,
        MouseButton::Right => BTN_RIGHT,
        MouseButton::Middle => BTN_MIDDLE,
        MouseButton::Back => BTN_SIDE,
        MouseButton::Forward => BTN_EXTRA,
    }
}

fn create_kbm(slot: u8) -> Result<RawUinput> {
    let dev = RawUinput::open()?;
    dev.set_bit(UI_SET_EVBIT, i32::from(EV_KEY))?;
    dev.set_bit(UI_SET_EVBIT, i32::from(EV_REL))?;
    for rel in [REL_X, REL_Y, REL_WHEEL] {
        dev.set_bit(UI_SET_RELBIT, i32::from(rel))?;
    }
    for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
        dev.set_bit(UI_SET_KEYBIT, i32::from(btn))?;
    }
    for key in 1..=120 {
        dev.set_bit(UI_SET_KEYBIT, key)?;
    }
    dev.create(
        &format!("sc-wisp Virtual Pointer/Keyboard ({slot})"),
        InputId {
            bustype: BUS_USB,
            vendor: 0x28DE,
            product: 0x5750,
            version: 1,
        },
        0,
    )?;
    Ok(dev)
}

fn create_gamepad(
    kind: VirtualGamepadKind,
    slot: u8,
) -> Result<(Option<RawUinput>, Option<RawUinput>)> {
    let (name, id, with_imu) = match kind {
        VirtualGamepadKind::None => return Ok((None, None)),
        VirtualGamepadKind::Xbox360 => (
            format!("Microsoft X-Box 360 pad (sc-wisp {slot})"),
            InputId {
                bustype: BUS_USB,
                vendor: 0x045E,
                product: 0x028E,
                version: 0x0110,
            },
            false,
        ),
        VirtualGamepadKind::DualSense => (
            format!(
                "Sony Interactive Entertainment DualSense Wireless Controller (sc-wisp {slot})"
            ),
            InputId {
                bustype: BUS_USB,
                vendor: 0x054C,
                product: 0x0CE6,
                version: 0x8111,
            },
            true,
        ),
    };

    let pad = RawUinput::open()?;
    pad.set_bit(UI_SET_EVBIT, i32::from(EV_KEY))?;
    pad.set_bit(UI_SET_EVBIT, i32::from(EV_ABS))?;
    pad.set_bit(UI_SET_EVBIT, i32::from(EV_FF))?;
    pad.set_bit(UI_SET_FFBIT, i32::from(FF_RUMBLE))?;

    for btn in [
        BTN_SOUTH, BTN_EAST, BTN_NORTH, BTN_WEST, BTN_TL, BTN_TR, BTN_TL2, BTN_TR2, BTN_SELECT,
        BTN_START, BTN_THUMBL, BTN_THUMBR,
    ] {
        pad.set_bit(UI_SET_KEYBIT, i32::from(btn))?;
    }
    for stick in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
        pad.setup_abs(stick, -32768, 32767, 128, 0)?;
    }
    for trigger in [ABS_Z, ABS_RZ] {
        pad.setup_abs(trigger, 0, 255, 0, 0)?;
    }
    for hat in [ABS_HAT0X, ABS_HAT0Y] {
        pad.setup_abs(hat, -1, 1, 0, 0)?;
    }
    pad.create(&name, id, 16)?;

    let imu = if with_imu {
        let motion = RawUinput::open()?;
        motion.set_bit(UI_SET_EVBIT, i32::from(EV_ABS))?;
        motion.set_bit(UI_SET_PROPBIT, INPUT_PROP_ACCELEROMETER)?;
        for axis in [ABS_X, ABS_Y, ABS_Z] {
            // +/-2g at 16384 LSB/g
            motion.setup_abs(axis, -32768, 32767, 0, 16384)?;
        }
        for axis in [ABS_RX, ABS_RY, ABS_RZ] {
            // +/-2000 deg/s at ~16 LSB/(deg/s)
            motion.setup_abs(axis, -32768, 32767, 0, 16)?;
        }
        motion.create(
            &format!("Sony Interactive Entertainment DualSense Wireless Controller Motion Sensors (sc-wisp {slot})"),
            id,
            0,
        )?;
        Some(motion)
    } else {
        None
    };

    Ok((Some(pad), imu))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn uinput_c_structs_match_linux_abi_sizes() {
        assert_eq!(size_of::<UinputSetup>(), 92);
        assert_eq!(size_of::<UinputAbsSetup>(), 28);
        assert_eq!(size_of::<InputEvent>(), 24);
        assert_eq!(size_of::<FfEffect>(), 48);
        assert_eq!(size_of::<UinputFfUpload>(), 104);
        assert_eq!(size_of::<UinputFfErase>(), 12);
    }
}
