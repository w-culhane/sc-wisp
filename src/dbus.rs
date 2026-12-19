//! Session D-Bus service (`org.scwisp.Input1`) and CLI client helpers.
//!
//! Provides crash-safe profile leasing tied to each caller's D-Bus unique name
//! (`NameOwnerChanged`), live profile reloading, controller telemetry, and
//! signals for profile transitions, system chords, and visual menu overlays.

use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, fdo, interface, message::Header};

use crate::profile::{Profile, ProfileStore};

pub const BUS_NAME: &str = "org.scwisp.Input1";
pub const OBJECT_PATH: &str = "/org/scwisp/Input1";
pub const INTERFACE: &str = "org.scwisp.Input1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerInfo {
    pub slot: u32,
    pub transport: String,
    pub battery_pct: u8,
    pub charging: bool,
    pub hidraw_path: String,
}

#[derive(Clone, Debug)]
struct Lease {
    id: u64,
    owner: String,
    profile: String,
    #[allow(dead_code)]
    app_id: String,
}

/// Shared daemon state synchronized between the D-Bus service and the input loop.
pub struct SharedState {
    profiles: ProfileStore,
    base_profile: String,
    leases: Vec<Lease>,
    next_lease_id: u64,
    controllers: Vec<ControllerInfo>,
}

impl SharedState {
    pub fn new(profiles: ProfileStore, base_profile: String) -> Self {
        let base_profile = if profiles.get(&base_profile).is_some() {
            base_profile
        } else {
            "desktop".into()
        };
        Self {
            profiles,
            base_profile,
            leases: Vec::new(),
            next_lease_id: 1,
            controllers: Vec::new(),
        }
    }

    pub fn active_profile_name(&self) -> &str {
        self.leases
            .last()
            .map(|lease| lease.profile.as_str())
            .unwrap_or(&self.base_profile)
    }

    pub fn active_profile(&self) -> Profile {
        let name = self.active_profile_name();
        self.profiles
            .get(name)
            .cloned()
            .unwrap_or_else(Profile::desktop)
    }

    pub fn profile_names(&self) -> Vec<String> {
        self.profiles.names()
    }

    pub fn reload_profiles(&mut self, store: ProfileStore) -> Vec<String> {
        self.profiles = store;
        self.profiles.names()
    }

    pub fn set_base_profile(&mut self, name: &str) -> Result<String> {
        if self.profiles.get(name).is_none() {
            anyhow::bail!("Unknown profile '{name}'");
        }
        self.base_profile = name.to_owned();
        Ok(self.active_profile_name().to_owned())
    }

    /// Cycle the currently active profile (top lease if any, otherwise base
    /// profile) across available non-passthrough profiles.
    pub fn cycle_profile(&mut self, step: isize) -> Option<String> {
        let names: Vec<String> = self
            .profiles
            .names()
            .into_iter()
            .filter(|name| !self.profiles.get(name).is_some_and(|p| p.passthrough))
            .collect();
        if names.is_empty() {
            return None;
        }
        let current = self.active_profile_name();
        let idx = names.iter().position(|n| n == current).unwrap_or(0);
        let next_idx = (idx as isize + step).rem_euclid(names.len() as isize) as usize;
        let next = names[next_idx].clone();
        if let Some(lease) = self.leases.last_mut() {
            lease.profile = next.clone();
        } else {
            self.base_profile = next.clone();
        }
        Some(next)
    }

    pub fn acquire_lease(
        &mut self,
        owner: String,
        profile: &str,
        app_id: &str,
    ) -> (u64, Vec<String>) {
        let resolved = if self.profiles.get(profile).is_some() {
            profile.to_owned()
        } else {
            tracing::warn!("Requested unknown profile '{profile}', falling back to 'gamepad'");
            "gamepad".to_owned()
        };
        let id = self.next_lease_id;
        self.next_lease_id += 1;
        self.leases.push(Lease {
            id,
            owner,
            profile: resolved,
            app_id: app_id.to_owned(),
        });
        (id, self.masked_hidraw_paths())
    }

    pub fn release_lease(&mut self, id: u64) -> Option<String> {
        let before = self.active_profile_name().to_owned();
        self.leases.retain(|lease| lease.id != id);
        let after = self.active_profile_name().to_owned();
        (before != after).then_some(after)
    }

    pub fn drop_owner(&mut self, owner: &str) -> Option<String> {
        let before = self.active_profile_name().to_owned();
        let before_len = self.leases.len();
        self.leases.retain(|lease| lease.owner != owner);
        if self.leases.len() == before_len {
            return None;
        }
        let after = self.active_profile_name().to_owned();
        (before != after).then_some(after)
    }

    pub fn set_controllers(&mut self, controllers: Vec<ControllerInfo>) -> bool {
        if self.controllers == controllers {
            return false;
        }
        self.controllers = controllers;
        true
    }

    pub fn controllers(&self) -> Vec<ControllerInfo> {
        self.controllers.clone()
    }

    pub fn masked_hidraw_paths(&self) -> Vec<String> {
        if self.active_profile().passthrough {
            return Vec::new();
        }
        self.controllers
            .iter()
            .map(|c| c.hidraw_path.clone())
            .collect()
    }
}

pub struct InputService {
    state: Arc<Mutex<SharedState>>,
}

impl InputService {
    pub fn new(state: Arc<Mutex<SharedState>>) -> Self {
        Self { state }
    }
}

#[interface(name = "org.scwisp.Input1")]
impl InputService {
    async fn acquire_profile(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        profile: &str,
        app_id: &str,
    ) -> (u64, Vec<String>) {
        let owner = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let (lease_id, hidraw_paths, active) = {
            let mut state = self.state.lock().unwrap();
            let (id, paths) = state.acquire_lease(owner, profile, app_id);
            (id, paths, state.active_profile_name().to_owned())
        };
        tracing::info!(
            lease_id,
            profile = active,
            app_id,
            "Acquired controller profile lease"
        );
        let _ = Self::profile_changed(&emitter, &active).await;
        (lease_id, hidraw_paths)
    }

    async fn release_profile(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        lease_id: u64,
    ) {
        let changed = self.state.lock().unwrap().release_lease(lease_id);
        tracing::info!(lease_id, "Released controller profile lease");
        if let Some(active) = changed {
            let _ = Self::profile_changed(&emitter, &active).await;
        }
    }

    async fn list_profiles(&self) -> Vec<String> {
        self.state.lock().unwrap().profile_names()
    }

    async fn reload_profiles(&self) -> fdo::Result<Vec<String>> {
        let store = ProfileStore::load().map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let names = self.state.lock().unwrap().reload_profiles(store);
        tracing::info!(count = names.len(), "Reloaded controller profiles");
        Ok(names)
    }

    async fn list_controllers(&self) -> Vec<(u32, String, u8, bool, String)> {
        self.state
            .lock()
            .unwrap()
            .controllers()
            .into_iter()
            .map(|c| {
                (
                    c.slot,
                    c.transport,
                    c.battery_pct,
                    c.charging,
                    c.hidraw_path,
                )
            })
            .collect()
    }

    async fn active_profile(&self) -> String {
        self.state.lock().unwrap().active_profile_name().to_owned()
    }

    async fn owned_hidraw_paths(&self) -> Vec<String> {
        self.state.lock().unwrap().masked_hidraw_paths()
    }

    async fn set_base_profile(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        profile: &str,
    ) -> fdo::Result<()> {
        let active = self
            .state
            .lock()
            .unwrap()
            .set_base_profile(profile)
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        let _ = Self::profile_changed(&emitter, &active).await;
        Ok(())
    }

    #[zbus(signal)]
    pub async fn controllers_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn profile_changed(emitter: &SignalEmitter<'_>, profile: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn system_action(emitter: &SignalEmitter<'_>, action: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn menu_updated(
        emitter: &SignalEmitter<'_>,
        pad: &str,
        visible: bool,
        active_slice: i32,
        labels: Vec<String>,
    ) -> zbus::Result<()>;
}

/// Watch `NameOwnerChanged` so crashed lease holders never leave stale profiles active.
pub fn spawn_owner_watcher(connection: Connection, state: Arc<Mutex<SharedState>>) {
    tokio::spawn(async move {
        let Ok(proxy) = fdo::DBusProxy::new(&connection).await else {
            return;
        };
        let Ok(mut stream) = proxy.receive_name_owner_changed().await else {
            return;
        };
        use zbus::export::ordered_stream::OrderedStreamExt;
        while let Some(signal) = stream.next().await {
            let Ok(args) = signal.args() else {
                continue;
            };
            if args.new_owner().is_none() {
                let vanished = args.name().as_str();
                let changed = state.lock().unwrap().drop_owner(vanished);
                if let Some(active) = changed {
                    tracing::info!(
                        owner = vanished,
                        profile = active,
                        "Caller disconnected; restored profile"
                    );
                    if let Ok(iface) = connection
                        .object_server()
                        .interface::<_, InputService>(OBJECT_PATH)
                        .await
                    {
                        let _ =
                            InputService::profile_changed(iface.signal_emitter(), &active).await;
                    }
                }
            }
        }
    });
}

/// CLI helper: query daemon status over session D-Bus.
pub async fn client_status() -> Result<(String, Vec<ControllerInfo>, Vec<String>)> {
    let conn = Connection::session()
        .await
        .context("Failed to connect to session D-Bus")?;
    let active: String = conn
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "ActiveProfile",
            &(),
        )
        .await
        .context("sc-wisp daemon is not running on session D-Bus")?
        .body()
        .deserialize()?;
    let raw_controllers: Vec<(u32, String, u8, bool, String)> = conn
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "ListControllers",
            &(),
        )
        .await?
        .body()
        .deserialize()?;
    let masked: Vec<String> = conn
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "OwnedHidrawPaths",
            &(),
        )
        .await?
        .body()
        .deserialize()?;
    let controllers = raw_controllers
        .into_iter()
        .map(
            |(slot, transport, battery_pct, charging, hidraw_path)| ControllerInfo {
                slot,
                transport,
                battery_pct,
                charging,
                hidraw_path,
            },
        )
        .collect();
    Ok((active, controllers, masked))
}

pub async fn client_set_base_profile(profile: &str) -> Result<()> {
    let conn = Connection::session()
        .await
        .context("Failed to connect to session D-Bus")?;
    conn.call_method(
        Some(BUS_NAME),
        OBJECT_PATH,
        Some(INTERFACE),
        "SetBaseProfile",
        &(profile,),
    )
    .await
    .with_context(|| format!("Failed to switch base profile to '{profile}'"))?;
    Ok(())
}

pub async fn client_reload_profiles() -> Result<Vec<String>> {
    let conn = Connection::session()
        .await
        .context("Failed to connect to session D-Bus")?;
    let names: Vec<String> = conn
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "ReloadProfiles",
            &(),
        )
        .await
        .context("Failed to reload profiles (is sc-wisp daemon running?)")?
        .body()
        .deserialize()?;
    Ok(names)
}

/// Active CLI lease held by `sc-wisp run` for the lifetime of a child process.
pub struct CliLease {
    conn: Connection,
    lease_id: u64,
}

impl CliLease {
    pub async fn acquire(profile: &str, app_id: &str) -> Result<Option<Self>> {
        let Ok(conn) = Connection::session().await else {
            return Ok(None);
        };
        let reply = match conn
            .call_method(
                Some(BUS_NAME),
                OBJECT_PATH,
                Some(INTERFACE),
                "AcquireProfile",
                &(profile, app_id),
            )
            .await
        {
            Ok(reply) => reply,
            Err(_) => return Ok(None),
        };
        let (lease_id, _paths): (u64, Vec<String>) = reply.body().deserialize()?;
        Ok(Some(Self { conn, lease_id }))
    }

    pub async fn release(self) {
        let _ = self
            .conn
            .call_method(
                Some(BUS_NAME),
                OBJECT_PATH,
                Some(INTERFACE),
                "ReleaseProfile",
                &(self.lease_id,),
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_stack_restores_previous_profile_and_drops_on_owner_crash() {
        let store = ProfileStore::load_with_dir(None).unwrap();
        let mut state = SharedState::new(store, "desktop".into());
        state.set_controllers(vec![ControllerInfo {
            slot: 0,
            transport: "puck".into(),
            battery_pct: 90,
            charging: false,
            hidraw_path: "/dev/hidraw4".into(),
        }]);

        assert_eq!(state.active_profile_name(), "desktop");
        let (lease1, paths1) = state.acquire_lease(":1.10".into(), "gamepad", "app-1");
        assert_eq!(state.active_profile_name(), "gamepad");
        assert_eq!(paths1, vec!["/dev/hidraw4"]);

        let (_lease2, paths2) = state.acquire_lease(":1.20".into(), "passthrough", "app-2");
        assert_eq!(state.active_profile_name(), "passthrough");
        assert!(paths2.is_empty(), "passthrough must not mask hidraw");

        assert_eq!(state.drop_owner(":1.20").as_deref(), Some("gamepad"));
        assert_eq!(state.active_profile_name(), "gamepad");

        assert_eq!(state.release_lease(lease1).as_deref(), Some("desktop"));
        assert_eq!(state.active_profile_name(), "desktop");
    }

    #[test]
    fn cycle_profile_walks_non_passthrough_profiles_both_ways() {
        let store = ProfileStore::load_with_dir(None).unwrap();
        let mut state = SharedState::new(store, "desktop".into());
        let next = state.cycle_profile(1).unwrap();
        assert_eq!(next, "dualsense-gyro");
        let back = state.cycle_profile(-1).unwrap();
        assert_eq!(back, "desktop");
        let wrapped = state.cycle_profile(-1).unwrap();
        assert_eq!(wrapped, "kbm", "skips passthrough when cycling");
    }
}
