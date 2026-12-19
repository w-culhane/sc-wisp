//! Main daemon loop: hotplug discovery, 250 Hz HID polling, lizard-mode
//! maintenance, haptic/rumble forwarding, virtual `uinput` output, and D-Bus signals.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use zbus::Connection;

use crate::dbus::{
    BUS_NAME, ControllerInfo, InputService, OBJECT_PATH, SharedState, spawn_owner_watcher,
};
use crate::engine::{MapperEngine, MenuUpdate};
use crate::hidraw::{DiscoveredDevice, HidrawDevice, Transport, discover_devices, pid_label};
use crate::profile::{ProfileStore, SystemActionKind};
use crate::protocol::{
    BatteryStatus, ChargeState, MAINTENANCE_INTERVAL_MS, ParsedPacket, RUMBLE_RESEND_INTERVAL_MS,
    TritonState, WirelessEvent, build_haptic_command, build_haptic_rumble,
    build_maintenance_feature_report, parse_packet,
};
use crate::uinput::VirtualOutput;

const TICK_INTERVAL: Duration = Duration::from_millis(4);
const RESCAN_INTERVAL: Duration = Duration::from_secs(1);

struct ActiveController {
    meta: DiscoveredDevice,
    hid: HidrawDevice,
    connected: bool,
    battery: BatteryStatus,
    state: TritonState,
    engine: MapperEngine,
    output: Option<VirtualOutput>,
    last_maintenance: Option<Instant>,
    last_imu_enabled: bool,
    last_rumble_sent: Instant,
    last_rumble: (u16, u16),
}

impl ActiveController {
    fn open(meta: DiscoveredDevice) -> Result<Self> {
        let hid = HidrawDevice::open(&meta.path)?;
        let connected = meta.transport != Transport::Puck;
        Ok(Self {
            meta,
            hid,
            connected,
            battery: BatteryStatus {
                charge_state: ChargeState::Unknown(0),
                level: 0,
                battery_mv: 0,
            },
            state: TritonState::default(),
            engine: MapperEngine::new(),
            output: None,
            last_maintenance: None,
            last_imu_enabled: false,
            last_rumble_sent: Instant::now(),
            last_rumble: (0, 0),
        })
    }

    fn info(&self) -> ControllerInfo {
        ControllerInfo {
            slot: u32::from(self.meta.slot),
            transport: self.meta.transport.as_str().to_owned(),
            battery_pct: self.battery.level,
            charging: self.battery.is_charging(),
            hidraw_path: self.meta.path.display().to_string(),
        }
    }
}

pub async fn run_daemon(default_profile: String) -> Result<()> {
    let profiles = ProfileStore::load()?;
    let shared = Arc::new(Mutex::new(SharedState::new(profiles, default_profile)));

    let connection = Connection::session()
        .await
        .context("Failed to connect to session D-Bus")?;
    connection
        .object_server()
        .at(OBJECT_PATH, InputService::new(Arc::clone(&shared)))
        .await
        .context("Failed to register D-Bus object")?;
    connection
        .request_name(BUS_NAME)
        .await
        .with_context(|| format!("Failed to acquire D-Bus name '{BUS_NAME}'"))?;
    spawn_owner_watcher(connection.clone(), Arc::clone(&shared));

    tracing::info!(
        bus = BUS_NAME,
        profile = shared.lock().unwrap().active_profile_name(),
        "sc-wisp daemon started"
    );

    let mut controllers: HashMap<PathBuf, ActiveController> = HashMap::new();
    let mut last_scan = Instant::now() - RESCAN_INTERVAL;
    let mut last_tick = Instant::now();
    let mut tick_timer = tokio::time::interval(TICK_INTERVAL);
    tick_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("Shutting down sc-wisp daemon");
                break;
            }
            _ = tick_timer.tick() => {}
        }

        let now = Instant::now();
        let dt = now.saturating_duration_since(last_tick).as_secs_f32();
        last_tick = now;

        // 1. Periodic hotplug rescan.
        if now.saturating_duration_since(last_scan) >= RESCAN_INTERVAL {
            last_scan = now;
            let discovered = discover_devices();
            let live_paths: std::collections::HashSet<PathBuf> =
                discovered.iter().map(|d| d.path.clone()).collect();
            controllers.retain(|path, _| live_paths.contains(path));

            for dev in discovered {
                if controllers.contains_key(&dev.path) {
                    continue;
                }
                match ActiveController::open(dev.clone()) {
                    Ok(ctrl) => {
                        tracing::info!(
                            path = %dev.path.display(),
                            device = pid_label(dev.product_id),
                            slot = dev.slot,
                            "Attached Triton endpoint"
                        );
                        controllers.insert(dev.path, ctrl);
                    }
                    Err(error) => {
                        tracing::debug!(
                            path = %dev.path.display(),
                            error = %error,
                            "Could not open hidraw device (check udev permissions)"
                        );
                    }
                }
            }
        }

        let active_profile = shared.lock().unwrap().active_profile();
        let mut disconnected_paths = Vec::new();
        let mut system_actions: Vec<SystemActionKind> = Vec::new();
        let mut menu_updates: Vec<MenuUpdate> = Vec::new();

        // 2. Drain HID reports, maintain lizard-off + IMU, emit uinput, route haptics.
        for (path, ctrl) in &mut controllers {
            let mut buf = [0u8; 64];
            loop {
                match ctrl.hid.read_packet(&mut buf) {
                    Ok(Some(len)) => match parse_packet(&buf[..len]) {
                        Some(ParsedPacket::State(state)) => {
                            ctrl.connected = true;
                            ctrl.state = state;
                        }
                        Some(ParsedPacket::Battery(batt)) => {
                            ctrl.battery = batt;
                        }
                        Some(ParsedPacket::Wireless(WirelessEvent::Connected)) => {
                            ctrl.connected = true;
                            ctrl.last_maintenance = None;
                        }
                        Some(ParsedPacket::Wireless(WirelessEvent::Disconnected)) => {
                            ctrl.connected = false;
                            if let Some(output) = &mut ctrl.output {
                                output.release_all();
                            }
                            ctrl.output = None;
                            ctrl.engine.reset();
                        }
                        Some(ParsedPacket::Unknown(_)) | None => {}
                    },
                    Ok(None) => break,
                    Err(error) => {
                        tracing::info!(
                            path = %path.display(),
                            error = %error,
                            "Controller disconnected"
                        );
                        disconnected_paths.push(path.clone());
                        break;
                    }
                }
            }

            if !ctrl.connected {
                continue;
            }

            // In passthrough mode, drop virtual devices and let hardware/game talk directly.
            if active_profile.passthrough {
                if let Some(output) = &mut ctrl.output {
                    output.release_all();
                }
                ctrl.output = None;
                continue;
            }

            // Maintain lizard-mode off & IMU streaming every 3 seconds.
            let need_imu = active_profile.needs_imu();
            let due_maintenance = ctrl.last_maintenance.is_none_or(|t| {
                now.saturating_duration_since(t) >= Duration::from_millis(MAINTENANCE_INTERVAL_MS)
            }) || ctrl.last_imu_enabled != need_imu;
            if due_maintenance {
                let report = build_maintenance_feature_report(need_imu);
                if let Err(error) = ctrl.hid.send_feature_report(&report) {
                    tracing::debug!(path = %path.display(), error = %error, "Maintenance report failed");
                }
                ctrl.last_maintenance = Some(now);
                ctrl.last_imu_enabled = need_imu;
            }

            // Ensure virtual uinput output exists and matches active profile's gamepad kind.
            match &mut ctrl.output {
                Some(output) => {
                    if let Err(error) =
                        output.reconfigure_gamepad(active_profile.virtual_gamepad, ctrl.meta.slot)
                    {
                        tracing::warn!(error = %error, "Failed to reconfigure virtual gamepad");
                    }
                }
                None => match VirtualOutput::new(active_profile.virtual_gamepad, ctrl.meta.slot) {
                    Ok(output) => ctrl.output = Some(output),
                    Err(error) => {
                        tracing::warn!(error = %error, "Failed to create /dev/uinput devices");
                        continue;
                    }
                },
            }

            let out = ctrl.engine.process(&ctrl.state, &active_profile, dt);
            if let Some(output) = &mut ctrl.output {
                let _ = output.emit(&out);
                let rumble = output.poll_rumble();
                let rumble_changed = rumble != ctrl.last_rumble;
                let rumble_active = rumble != (0, 0);
                let rumble_due = rumble_active
                    && now.saturating_duration_since(ctrl.last_rumble_sent)
                        >= Duration::from_millis(RUMBLE_RESEND_INTERVAL_MS);
                if rumble_changed || rumble_due {
                    let pkt = build_haptic_rumble(rumble.0, rumble.1);
                    let _ = ctrl.hid.write_output_report(&pkt);
                    ctrl.last_rumble = rumble;
                    ctrl.last_rumble_sent = now;
                }
            }

            for (side, cmd, gain_db) in out.haptics {
                let pkt = build_haptic_command(side, cmd, gain_db);
                let _ = ctrl.hid.write_output_report(&pkt);
            }
            system_actions.extend(out.system_actions);
            menu_updates.extend(out.menu_updates);
        }

        for path in disconnected_paths {
            controllers.remove(&path);
        }

        // 3. Apply daemon-internal chords (profile cycling) and publish D-Bus signals.
        let mut cycled_profile = None;
        let mut dbus_actions: Vec<&'static str> = Vec::new();
        for action in system_actions {
            match action {
                SystemActionKind::PrevProfile => {
                    if let Some(next) = shared.lock().unwrap().cycle_profile(-1) {
                        tracing::info!(profile = next, "Cycled to previous controller profile");
                        cycled_profile = Some(next);
                    }
                }
                SystemActionKind::NextProfile => {
                    if let Some(next) = shared.lock().unwrap().cycle_profile(1) {
                        tracing::info!(profile = next, "Cycled to next controller profile");
                        cycled_profile = Some(next);
                    }
                }
                other => {
                    if let Some(name) = other.dbus_name() {
                        dbus_actions.push(name);
                    }
                }
            }
        }

        let snapshot: Vec<ControllerInfo> = controllers
            .values()
            .filter(|c| c.connected)
            .map(ActiveController::info)
            .collect();
        let controllers_changed = shared.lock().unwrap().set_controllers(snapshot);

        if (controllers_changed
            || cycled_profile.is_some()
            || !dbus_actions.is_empty()
            || !menu_updates.is_empty())
            && let Ok(iface) = connection
                .object_server()
                .interface::<_, InputService>(OBJECT_PATH)
                .await
        {
            let emitter = iface.signal_emitter();
            if controllers_changed {
                let _ = InputService::controllers_changed(emitter).await;
            }
            if let Some(profile) = cycled_profile {
                let _ = InputService::profile_changed(emitter, &profile).await;
            }
            for action in dbus_actions {
                let _ = InputService::system_action(emitter, action).await;
            }
            for update in menu_updates {
                let _ = InputService::menu_updated(
                    emitter,
                    update.pad,
                    update.visible,
                    update.active_slice,
                    update.labels,
                )
                .await;
            }
        }
    }

    for ctrl in controllers.values_mut() {
        if let Some(output) = &mut ctrl.output {
            output.release_all();
        }
    }
    Ok(())
}
