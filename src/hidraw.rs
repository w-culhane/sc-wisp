//! Linux `/dev/hidraw*` discovery and non-blocking I/O for Valve Triton hardware.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::protocol::{
    DONGLE_INTERFACE_MAX, DONGLE_INTERFACE_MIN, FEATURE_REPORT_BYTES, PID_NEREID_DONGLE,
    PID_PROTEUS_DONGLE, PID_TRITON_BLE, PID_TRITON_USB, is_dongle_pid, is_supported_device,
};

/// `HIDIOCSFEATURE(64)` on Linux (`_IOWR('H', 0x06, 64)`).
const HIDIOCSFEATURE_64: libc::c_ulong = 0xC040_4806;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Usb,
    Bluetooth,
    Puck,
}

impl Transport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usb => "usb",
            Self::Bluetooth => "ble",
            Self::Puck => "puck",
        }
    }
}

/// A discovered Triton `/dev/hidraw*` endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub path: PathBuf,
    pub vendor_id: u16,
    pub product_id: u16,
    pub transport: Transport,
    /// Puck slot index (0..4) for wireless dongles, or 0 for wired/BLE.
    pub slot: u8,
}

/// Scan `/sys/class/hidraw` for all supported 2026 Steam Controller endpoints.
pub fn discover_devices() -> Vec<DiscoveredDevice> {
    discover_in(Path::new("/sys/class/hidraw"))
}

fn discover_in(sysfs_root: &Path) -> Vec<DiscoveredDevice> {
    let Ok(entries) = fs::read_dir(sysfs_root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with("hidraw") {
            continue;
        }
        let sys_dir = entry.path();
        let uevent_path = sys_dir.join("device/uevent");
        let Ok(uevent) = fs::read_to_string(&uevent_path) else {
            continue;
        };
        let Some((_bus, vid, pid)) = parse_uevent_hid_id(&uevent) else {
            continue;
        };
        if !is_supported_device(vid, pid) {
            continue;
        }
        let (transport, slot) = if is_dongle_pid(pid) {
            let Some(iface) = read_usb_interface_number(&sys_dir.join("device")) else {
                continue;
            };
            if !(DONGLE_INTERFACE_MIN..=DONGLE_INTERFACE_MAX).contains(&iface) {
                continue;
            }
            (Transport::Puck, iface - DONGLE_INTERFACE_MIN)
        } else if pid == PID_TRITON_BLE {
            (Transport::Bluetooth, 0)
        } else if pid == PID_TRITON_USB {
            (Transport::Usb, 0)
        } else {
            continue;
        };

        found.push(DiscoveredDevice {
            path: PathBuf::from("/dev").join(name),
            vendor_id: vid,
            product_id: pid,
            transport,
            slot,
        });
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// Parse `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` from a sysfs `device/uevent` file.
pub fn parse_uevent_hid_id(uevent: &str) -> Option<(u16, u16, u16)> {
    let line = uevent
        .lines()
        .find_map(|line| line.strip_prefix("HID_ID="))?;
    let mut parts = line.split(':');
    let bus = u16::from_str_radix(parts.next()?, 16).ok()?;
    let vid = u16::from_str_radix(parts.next()?, 16).ok()?;
    let pid = u16::from_str_radix(parts.next()?, 16).ok()?;
    Some((bus, vid, pid))
}

/// Walk up from `/sys/class/hidraw/hidrawN/device` to read `bInterfaceNumber`.
fn read_usb_interface_number(device_dir: &Path) -> Option<u8> {
    let mut current = fs::canonicalize(device_dir).ok()?;
    for _ in 0..4 {
        let iface_file = current.join("bInterfaceNumber");
        if let Ok(contents) = fs::read_to_string(&iface_file)
            && let Ok(num) = u8::from_str_radix(contents.trim(), 16)
        {
            return Some(num);
        }
        current = current.parent()?.to_path_buf();
    }
    None
}

/// Open `/dev/hidraw*` file handle for non-blocking packet reads and haptic writes.
pub struct HidrawDevice {
    path: PathBuf,
    file: File,
}

impl HidrawDevice {
    pub fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .with_context(|| format!("Failed to open '{}'", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read one HID input report without blocking; `Ok(None)` when no data is ready.
    pub fn read_packet(&mut self, buf: &mut [u8; 64]) -> io::Result<Option<usize>> {
        match self.file.read(buf) {
            Ok(0) => Ok(None),
            Ok(n) => Ok(Some(n)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Write an output report (e.g. rumble `0x80` or haptic tick `0x82`).
    pub fn write_output_report(&mut self, data: &[u8]) -> io::Result<()> {
        self.file.write_all(data)
    }

    /// Send a 64-byte HID feature report via `HIDIOCSFEATURE`.
    pub fn send_feature_report(&self, report: &[u8; FEATURE_REPORT_BYTES]) -> io::Result<()> {
        let mut buf = *report;
        let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), HIDIOCSFEATURE_64, buf.as_mut_ptr()) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

/// Helper used by tests and diagnostics to describe a discovered transport.
pub fn pid_label(pid: u16) -> &'static str {
    match pid {
        PID_TRITON_USB => "Triton USB",
        PID_TRITON_BLE => "Triton BLE",
        PID_PROTEUS_DONGLE => "Proteus Puck",
        PID_NEREID_DONGLE => "Nereid Dongle",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hid_id_from_uevent() {
        let uevent = "DRIVER=hid-generic\nHID_ID=0003:000028DE:00001304\nHID_NAME=Valve\n";
        assert_eq!(parse_uevent_hid_id(uevent), Some((0x0003, 0x28DE, 0x1304)));
        let ble = "HID_ID=0005:000028DE:00001303\n";
        assert_eq!(parse_uevent_hid_id(ble), Some((0x0005, 0x28DE, 0x1303)));
        assert_eq!(parse_uevent_hid_id("NO_ID=1\n"), None);
    }

    #[test]
    fn filters_dongle_interfaces_to_slots_two_through_five() {
        let root = tempfile::tempdir().unwrap();
        // Interface 1 (ignored: dongle keyboard/mouse/control)
        let iface1 = root.path().join("usb_if1");
        fs::create_dir_all(iface1.join("hid")).unwrap();
        fs::write(iface1.join("bInterfaceNumber"), "01\n").unwrap();
        fs::write(iface1.join("hid/uevent"), "HID_ID=0003:000028DE:00001304\n").unwrap();
        fs::create_dir_all(root.path().join("sys/hidraw0")).unwrap();
        std::os::unix::fs::symlink(iface1.join("hid"), root.path().join("sys/hidraw0/device"))
            .unwrap();

        // Interface 3 (slot 1 on Puck)
        let iface3 = root.path().join("usb_if3");
        fs::create_dir_all(iface3.join("hid")).unwrap();
        fs::write(iface3.join("bInterfaceNumber"), "03\n").unwrap();
        fs::write(iface3.join("hid/uevent"), "HID_ID=0003:000028DE:00001304\n").unwrap();
        fs::create_dir_all(root.path().join("sys/hidraw1")).unwrap();
        std::os::unix::fs::symlink(iface3.join("hid"), root.path().join("sys/hidraw1/device"))
            .unwrap();

        let devices = discover_in(&root.path().join("sys"));
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].path, PathBuf::from("/dev/hidraw1"));
        assert_eq!(devices[0].transport, Transport::Puck);
        assert_eq!(devices[0].slot, 1);
    }
}
