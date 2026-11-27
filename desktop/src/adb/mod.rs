//! ADB management module for SnapPaste.
//!
//! Handles device detection, event-driven tracking (`adb track-devices`),
//! per-device port forwarding, and automatic service setup.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Creation flags value to suppress console window popup on Windows.
pub const CREATE_NO_WINDOW: u32 = 0x08000000;

/// True once Windows begins logoff/shutdown/restart. Spawning adb.exe then fails
/// DLL init and pops an "Application Error (0xc0000142)" dialog, so callers skip it.
fn is_shutting_down() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// Device status as parsed from ADB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    /// Device is connected and authorized.
    Device,
    /// Device is connected but unauthorized.
    Unauthorized,
    /// Device is in recovery or fastboot or offline.
    Offline,
    /// No device or disconnected.
    None,
}

/// Information about a connected Android device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// ADB serial number.
    pub serial: String,
    /// Connection authorization status.
    pub status: DeviceStatus,
    /// Model name parsed from `adb devices -l` (if available).
    pub model: Option<String>,
}

/// Events emitted during device tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbDeviceEvent {
    /// Device attached or changed status.
    DeviceChanged(DeviceInfo),
    /// Device detached.
    DeviceDisconnected(String),
}

/// Manages interaction with the Android Debug Bridge (ADB).
#[derive(Clone)]
pub struct ADBManager {
    local_port: u16,
    device_port: u16,
}

impl ADBManager {
    /// Creates a new `ADBManager` instance.
    pub fn new(local_port: u16, device_port: u16) -> Self {
        Self {
            local_port,
            device_port,
        }
    }

    /// Enumerates all currently connected Android devices using `adb devices -l`.
    pub fn list_devices(&self) -> Vec<DeviceInfo> {
        if is_shutting_down() {
            return Vec::new();
        }
        let output = match Command::new("adb")
            .creation_flags(CREATE_NO_WINDOW)
            .arg("devices")
            .arg("-l")
            .output()
        {
            Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
            Err(e) => {
                log::error!("Failed to execute 'adb devices -l': {}", e);
                return Vec::new();
            }
        };

        Self::parse_devices_output(&output)
    }

    /// Helper to parse `adb devices -l` output.
    pub fn parse_devices_output(output: &str) -> Vec<DeviceInfo> {
        let mut devices = Vec::new();
        let mut lines = output.lines();

        // Skip "List of devices attached"
        if lines.next().is_none() {
            return devices;
        }

        for line in lines {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                let serial = parts[0].to_string();
                let status = match parts[1] {
                    "device" => DeviceStatus::Device,
                    "unauthorized" => DeviceStatus::Unauthorized,
                    "offline" => DeviceStatus::Offline,
                    _ => DeviceStatus::None,
                };

                let mut model = None;
                for part in &parts[2..] {
                    if let Some(m) = part.strip_prefix("model:") {
                        model = Some(m.replace('_', " "));
                    }
                }

                if status != DeviceStatus::None {
                    devices.push(DeviceInfo {
                        serial,
                        status,
                        model,
                    });
                }
            }
        }

        devices
    }

    /// Spawns an event-driven background thread monitoring device connect/disconnect events.
    pub fn start_device_tracker(
        &self,
        event_tx: Sender<AdbDeviceEvent>,
        is_running: Arc<AtomicBool>,
    ) -> thread::JoinHandle<()> {
        let manager = self.clone();
        thread::Builder::new()
            .name("AdbDeviceTracker".to_string())
            .spawn(move || {
                log::info!("Starting ADB device tracker scanner...");
                let mut last_devices = Vec::new();
                while is_running.load(Ordering::Relaxed) {
                    if is_shutting_down() {
                        log::info!("System shutting down; stopping ADB device tracker.");
                        break;
                    }
                    let current = manager.list_devices();
                    for dev in &current {
                        if !last_devices.iter().any(|d: &DeviceInfo| d.serial == dev.serial && d.status == dev.status) {
                            let _ = event_tx.send(AdbDeviceEvent::DeviceChanged(dev.clone()));
                        }
                    }
                    for old in &last_devices {
                        if !current.iter().any(|d: &DeviceInfo| d.serial == old.serial) {
                            let _ = event_tx.send(AdbDeviceEvent::DeviceDisconnected(old.serial.clone()));
                        }
                    }
                    last_devices = current;
                    thread::sleep(Duration::from_millis(1200));
                }
            })
            .expect("Failed to spawn ADB device tracker thread")
    }

    /// Establishes port reversing for a specific Android device.
    pub fn setup_forward_for_device(&self, serial: &str) -> Result<(), String> {
        if is_shutting_down() {
            return Err("System shutting down".to_string());
        }
        let local_arg = format!("tcp:{}", self.local_port);
        let device_arg = format!("tcp:{}", self.device_port);

        let mut cmd = Command::new("adb");
        cmd.creation_flags(CREATE_NO_WINDOW)
            .arg("-s")
            .arg(serial)
            .arg("reverse")
            .arg(&local_arg)
            .arg(&device_arg);

        log::info!("Executing: adb -s {} reverse {} {}", serial, local_arg, device_arg);
        match cmd.output() {
            Ok(output) => {
                if output.status.success() {
                    Ok(())
                } else {
                    let err = String::from_utf8_lossy(&output.stderr);
                    Err(format!("adb reverse failed for {}: {}", serial, err.trim()))
                }
            }
            Err(e) => Err(format!("Failed to execute adb reverse: {}", e)),
        }
    }

    /// Clears port reversing for a specific Android device.
    pub fn clear_forward_for_device(&self, serial: &str) {
        if is_shutting_down() {
            return;
        }
        let local_arg = format!("tcp:{}", self.local_port);
        let mut cmd = Command::new("adb");
        cmd.creation_flags(CREATE_NO_WINDOW)
            .arg("-s")
            .arg(serial)
            .arg("reverse")
            .arg("--remove")
            .arg(&local_arg);

        log::info!("Removing adb reverse on {} for device {}", local_arg, serial);
        let _ = cmd.status();
    }

    /// Automatically grants required storage and notification permissions to SnapPaste on the device.
    pub fn grant_required_permissions_for_device(&self, serial: &str) {
        if is_shutting_down() {
            return;
        }
        let permissions = [
            "android.permission.READ_MEDIA_IMAGES",
            "android.permission.READ_EXTERNAL_STORAGE",
            "android.permission.POST_NOTIFICATIONS",
        ];

        for perm in &permissions {
            let mut cmd = Command::new("adb");
            cmd.creation_flags(CREATE_NO_WINDOW)
                .arg("-s")
                .arg(serial)
                .arg("shell")
                .arg("pm")
                .arg("grant")
                .arg("com.snappaste.app")
                .arg(perm);

            match cmd.status() {
                Ok(status) if status.success() => {
                    log::info!("Device {}: Successfully granted {}.", serial, perm);
                }
                _ => {
                    log::warn!("Device {}: Could not grant {} (app might not be installed yet).", serial, perm);
                }
            }
        }
    }

    /// Automatically starts the SnapPaste foreground service on the device.
    pub fn start_service_for_device(&self, serial: &str) {
        if is_shutting_down() {
            return;
        }
        let mut cmd = Command::new("adb");
        cmd.creation_flags(CREATE_NO_WINDOW)
            .arg("-s")
            .arg(serial)
            .arg("shell")
            .arg("am")
            .arg("start-foreground-service")
            .arg("-n")
            .arg("com.snappaste.app/com.snappaste.app.service.SnapPasteService");

        log::info!("Starting SnapPaste foreground service on device {}...", serial);
        let _ = cmd.status();
    }
}
