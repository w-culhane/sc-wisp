//! Live hardware diagnostic inspector (`sc-wisp inspect`) for Day-1 Triton
//! bring-up: dumps parsed buttons, Grip Sense, trackpads, IMU, battery,
//! wireless events, and optional raw hex packets directly from `/dev/hidraw*`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::hidraw::{DiscoveredDevice, HidrawDevice, Transport, discover_devices, pid_label};
use crate::protocol::{
    BatteryStatus, Buttons, ChargeState, MAINTENANCE_INTERVAL_MS, ParsedPacket, TritonState,
    WirelessEvent, build_maintenance_feature_report, parse_packet,
};

const POLL_INTERVAL: Duration = Duration::from_millis(4);

#[derive(Clone, Debug)]
pub struct InspectOptions {
    pub device: Option<PathBuf>,
    pub raw: bool,
    pub enable_imu: bool,
    pub passive: bool,
    pub rate: Duration,
}

struct WatchedDevice {
    meta: DiscoveredDevice,
    hid: HidrawDevice,
    connected: bool,
    last_maintenance: Option<Instant>,
    last_printed: Option<Instant>,
    last_buttons: Buttons,
}

impl WatchedDevice {
    fn open(meta: DiscoveredDevice) -> Result<Self> {
        let hid = HidrawDevice::open(&meta.path)?;
        let connected = meta.transport != Transport::Puck;
        Ok(Self {
            meta,
            hid,
            connected,
            last_maintenance: None,
            last_printed: None,
            last_buttons: Buttons(0),
        })
    }

    fn should_print_state(&self, now: Instant, buttons: Buttons, rate: Duration) -> bool {
        should_print_state(self.last_printed, self.last_buttons, now, buttons, rate)
    }
}

fn should_print_state(
    last_printed: Option<Instant>,
    last_buttons: Buttons,
    now: Instant,
    buttons: Buttons,
    rate: Duration,
) -> bool {
    if buttons != last_buttons {
        return true;
    }
    last_printed.is_none_or(|prev| now.saturating_duration_since(prev) >= rate)
}

pub async fn run_inspect(opts: InspectOptions) -> Result<()> {
    let discovered = if let Some(path) = opts.device {
        vec![DiscoveredDevice {
            path,
            vendor_id: crate::protocol::VALVE_VID,
            product_id: crate::protocol::PID_TRITON_USB,
            transport: Transport::Usb,
            slot: 0,
        }]
    } else {
        discover_devices()
    };

    if discovered.is_empty() {
        bail!(
            "No Valve Triton hidraw devices found (28de:1302/1303/1304/1305). \
             Check USB/Puck/Bluetooth connection and udev rules (hardware.sc-wisp.enable)."
        );
    }

    let mut devices = Vec::with_capacity(discovered.len());
    for dev in discovered {
        println!(
            "Opening {} ({}, slot {})",
            dev.path.display(),
            pid_label(dev.product_id),
            dev.slot
        );
        let watched = WatchedDevice::open(dev).context(
            "Could not open hidraw device (ensure your user has udev uaccess permissions)",
        )?;
        devices.push(watched);
    }

    println!(
        "Inspecting {} endpoint(s) [imu={}, passive={}, raw={}, rate={}ms]. Press Ctrl-C to stop.",
        devices.len(),
        opts.enable_imu,
        opts.passive,
        opts.raw,
        opts.rate.as_millis()
    );

    let mut ticker = tokio::time::interval(POLL_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("\nStopped inspecting.");
                break;
            }
            _ = ticker.tick() => {}
        }

        let now = Instant::now();
        for dev in &mut devices {
            if !opts.passive && dev.connected {
                let due = dev.last_maintenance.is_none_or(|prev| {
                    now.saturating_duration_since(prev)
                        >= Duration::from_millis(MAINTENANCE_INTERVAL_MS)
                });
                if due {
                    let report = build_maintenance_feature_report(opts.enable_imu);
                    if let Err(error) = dev.hid.send_feature_report(&report) {
                        eprintln!(
                            "[slot {}] maintenance feature report failed: {error}",
                            dev.meta.slot
                        );
                    }
                    dev.last_maintenance = Some(now);
                }
            }

            let mut buf = [0u8; 64];
            loop {
                match dev.hid.read_packet(&mut buf) {
                    Ok(Some(len)) => {
                        let pkt = &buf[..len];
                        if opts.raw {
                            println!("[slot {}] raw ({len}B): {}", dev.meta.slot, format_hex(pkt));
                        }
                        match parse_packet(pkt) {
                            Some(ParsedPacket::State(state)) => {
                                if !dev.connected {
                                    dev.connected = true;
                                    dev.last_maintenance = None;
                                }
                                if dev.should_print_state(now, state.buttons, opts.rate) {
                                    println!("{}", format_state(dev.meta.slot, &state));
                                    dev.last_printed = Some(now);
                                    dev.last_buttons = state.buttons;
                                }
                            }
                            Some(ParsedPacket::Battery(batt)) => {
                                println!("{}", format_battery(dev.meta.slot, batt));
                            }
                            Some(ParsedPacket::Wireless(WirelessEvent::Connected)) => {
                                dev.connected = true;
                                dev.last_maintenance = None;
                                println!("[slot {}] wireless: connected", dev.meta.slot);
                            }
                            Some(ParsedPacket::Wireless(WirelessEvent::Disconnected)) => {
                                dev.connected = false;
                                println!("[slot {}] wireless: disconnected", dev.meta.slot);
                            }
                            Some(ParsedPacket::Unknown(id)) => {
                                println!(
                                    "[slot {}] unknown report 0x{id:02x} ({len}B): {}",
                                    dev.meta.slot,
                                    format_hex(pkt)
                                );
                            }
                            None => {
                                println!(
                                    "[slot {}] short/malformed packet ({len}B): {}",
                                    dev.meta.slot,
                                    format_hex(pkt)
                                );
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        eprintln!(
                            "[slot {}] read error on {}: {error}",
                            dev.meta.slot,
                            dev.meta.path.display()
                        );
                        break;
                    }
                }
            }
        }
    }

    Ok(())
}

/// Format all active buttons, paddles, capacitive touches, and Grip Sense flags.
pub fn format_buttons(buttons: Buttons) -> String {
    const NAMES: &[(u32, &str)] = &[
        (Buttons::A, "A"),
        (Buttons::B, "B"),
        (Buttons::X, "X"),
        (Buttons::Y, "Y"),
        (Buttons::DPAD_UP, "UP"),
        (Buttons::DPAD_DOWN, "DOWN"),
        (Buttons::DPAD_LEFT, "LEFT"),
        (Buttons::DPAD_RIGHT, "RIGHT"),
        (Buttons::L1, "L1"),
        (Buttons::R1, "R1"),
        (Buttons::L3, "L3"),
        (Buttons::R3, "R3"),
        (Buttons::L4, "L4"),
        (Buttons::R4, "R4"),
        (Buttons::L5, "L5"),
        (Buttons::R5, "R5"),
        (Buttons::VIEW, "VIEW"),
        (Buttons::MENU, "MENU"),
        (Buttons::STEAM, "STEAM"),
        (Buttons::QAM, "QAM"),
        (Buttons::LEFT_TRIGGER_CLICK, "LT_CLICK"),
        (Buttons::RIGHT_TRIGGER_CLICK, "RT_CLICK"),
        (Buttons::LEFT_STICK_TOUCH, "LS_TOUCH"),
        (Buttons::RIGHT_STICK_TOUCH, "RS_TOUCH"),
        (Buttons::LEFT_PAD_TOUCH, "LP_TOUCH"),
        (Buttons::LEFT_PAD_CLICK, "LP_CLICK"),
        (Buttons::RIGHT_PAD_TOUCH, "RP_TOUCH"),
        (Buttons::RIGHT_PAD_CLICK, "RP_CLICK"),
        (Buttons::LEFT_GRIP_TOUCH, "L_GRIP"),
        (Buttons::RIGHT_GRIP_TOUCH, "R_GRIP"),
    ];
    let active: Vec<&str> = NAMES
        .iter()
        .filter_map(|&(mask, name)| buttons.has(mask).then_some(name))
        .collect();
    if active.is_empty() {
        "none".to_owned()
    } else {
        active.join("+")
    }
}

/// Format one parsed Triton state snapshot as a single readable telemetry line.
pub fn format_state(slot: u8, state: &TritonState) -> String {
    let lp = if state.left_pad.touched {
        format!(
            "({:+.2},{:+.2} p={:.2})",
            state.left_pad.x, state.left_pad.y, state.left_pad.pressure
        )
    } else {
        "off".to_owned()
    };
    let rp = if state.right_pad.touched {
        format!(
            "({:+.2},{:+.2} p={:.2})",
            state.right_pad.x, state.right_pad.y, state.right_pad.pressure
        )
    } else {
        "off".to_owned()
    };
    format!(
        "[slot {slot}] seq={:3} LS=({:6},{:6}) RS=({:6},{:6}) LT={:5} RT={:5} LP={lp} RP={rp} gyro=({:+.2},{:+.2},{:+.2}) btn=[{}]",
        state.seq_num,
        state.left_stick.0,
        state.left_stick.1,
        state.right_stick.0,
        state.right_stick.1,
        state.trigger_left,
        state.trigger_right,
        state.imu.gyro_rad_s[0],
        state.imu.gyro_rad_s[1],
        state.imu.gyro_rad_s[2],
        format_buttons(state.buttons),
    )
}

/// Format a parsed Triton battery packet.
pub fn format_battery(slot: u8, batt: BatteryStatus) -> String {
    let state = match batt.charge_state {
        ChargeState::Reset => "reset",
        ChargeState::Discharging => "discharging",
        ChargeState::Charging => "charging",
        ChargeState::SrcValidate => "validating",
        ChargeState::ChargingDone => "full",
        ChargeState::Unknown(_) => "unknown",
    };
    format!(
        "[slot {slot}] battery: {}% ({state}, {}mV)",
        batt.level, batt.battery_mv
    )
}

/// Format raw packet bytes as space-separated lowercase hex.
pub fn format_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ImuSample, TrackpadState};

    #[test]
    fn formats_buttons_including_paddles_and_grip_sense() {
        assert_eq!(format_buttons(Buttons(0)), "none");
        let btns = Buttons(
            Buttons::A
                | Buttons::L4
                | Buttons::R5
                | Buttons::STEAM
                | Buttons::LEFT_GRIP_TOUCH
                | Buttons::RIGHT_PAD_TOUCH,
        );
        assert_eq!(format_buttons(btns), "A+L4+R5+STEAM+RP_TOUCH+L_GRIP");
    }

    #[test]
    fn formats_state_battery_and_hex_summaries() {
        let state = TritonState {
            seq_num: 12,
            buttons: Buttons(Buttons::X | Buttons::RIGHT_GRIP_TOUCH | Buttons::RIGHT_PAD_TOUCH),
            trigger_left: 500,
            trigger_right: 32000,
            left_stick: (-100, 200),
            right_stick: (300, -400),
            left_pad: TrackpadState::default(),
            right_pad: TrackpadState {
                touched: true,
                x: 0.5,
                y: -0.25,
                pressure: 0.75,
                ..Default::default()
            },
            imu: ImuSample {
                gyro_rad_s: [0.1, -0.2, 0.3],
                ..Default::default()
            },
        };
        let line = format_state(1, &state);
        assert!(line.contains("[slot 1]"), "{line}");
        assert!(line.contains("LP=off"), "{line}");
        assert!(line.contains("RP=(+0.50,-0.25 p=0.75)"), "{line}");
        assert!(line.contains("btn=[X+RP_TOUCH+R_GRIP]"), "{line}");

        let batt = format_battery(
            0,
            BatteryStatus {
                charge_state: ChargeState::Charging,
                level: 72,
                battery_mv: 3980,
            },
        );
        assert_eq!(batt, "[slot 0] battery: 72% (charging, 3980mV)");
        assert_eq!(format_hex(&[0x47, 0x0a, 0xff]), "47 0a ff");
    }

    #[test]
    fn throttles_steady_state_but_prints_button_edges_immediately() {
        let t0 = Instant::now();
        let rate = Duration::from_millis(100);

        // First packet always prints.
        assert!(should_print_state(None, Buttons(0), t0, Buttons(0), rate));
        // Unchanged buttons within rate window are throttled.
        assert!(!should_print_state(
            Some(t0),
            Buttons(0),
            t0 + Duration::from_millis(20),
            Buttons(0),
            rate
        ));
        // Button change prints immediately even inside rate window.
        assert!(should_print_state(
            Some(t0),
            Buttons(0),
            t0 + Duration::from_millis(20),
            Buttons(Buttons::L4),
            rate
        ));
        // Steady state prints once rate elapses.
        assert!(should_print_state(
            Some(t0),
            Buttons(Buttons::L4),
            t0 + Duration::from_millis(100),
            Buttons(Buttons::L4),
            rate
        ));
    }
}
