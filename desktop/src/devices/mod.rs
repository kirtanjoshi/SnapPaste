//! Device registry module for SnapPaste Desktop.
//!
//! Persists paired Android devices to `devices.json`.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Information about a paired Android device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    /// Persistent UUID of the Android device.
    pub device_id: String,
    /// Human-readable model or nickname.
    pub display_name: String,
    /// Secure pairing token.
    pub pairing_token: String,
    /// Unix timestamp (seconds) of last successful connection.
    pub last_connected: u64,
    /// Last known ADB serial number (if attached via USB).
    pub adb_serial: Option<String>,
    /// Whether syncing is paused for this specific device.
    #[serde(default)]
    pub is_paused: bool,
}

/// Internal map of devices stored on disk.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DeviceStore {
    devices: HashMap<String, PairedDevice>,
}

/// Thread-safe registry for managing paired devices.
#[derive(Clone)]
pub struct DeviceRegistry {
    filepath: PathBuf,
    store: Arc<RwLock<DeviceStore>>,
}

impl DeviceRegistry {
    /// Creates a new `DeviceRegistry` and loads existing devices from `devices.json`.
    pub fn new() -> Self {
        let filepath = PathBuf::from("devices.json");
        let store = Self::load_from_disk(&filepath);
        Self {
            filepath,
            store: Arc::new(RwLock::new(store)),
        }
    }

    /// Creates a registry with a custom filepath (useful for unit tests).
    #[allow(dead_code)]
    pub fn with_path<P: AsRef<Path>>(path: P) -> Self {
        let filepath = path.as_ref().to_path_buf();
        let store = Self::load_from_disk(&filepath);
        Self {
            filepath,
            store: Arc::new(RwLock::new(store)),
        }
    }

    fn load_from_disk(path: &Path) -> DeviceStore {
        if !path.exists() {
            return DeviceStore::default();
        }

        match fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_else(|e| {
                log::error!("Failed to parse devices.json: {}. Initializing empty store.", e);
                DeviceStore::default()
            }),
            Err(e) => {
                log::error!("Failed to read devices.json: {}. Initializing empty store.", e);
                DeviceStore::default()
            }
        }
    }

    fn save_to_disk(&self, store: &DeviceStore) -> Result<(), String> {
        let json_str = serde_json::to_string_pretty(store)
            .map_err(|e| format!("Failed to serialize device store: {}", e))?;
        fs::write(&self.filepath, json_str)
            .map_err(|e| format!("Failed to write {}: {}", self.filepath.display(), e))
    }

    /// List all paired devices sorted by last connected timestamp descending.
    pub fn list(&self) -> Vec<PairedDevice> {
        let guard = self.store.read().unwrap();
        let mut list: Vec<PairedDevice> = guard.devices.values().cloned().collect();
        list.sort_by(|a, b| b.last_connected.cmp(&a.last_connected));
        list
    }

    /// Look up a paired device by its UUID.
    pub fn get(&self, device_id: &str) -> Option<PairedDevice> {
        let guard = self.store.read().unwrap();
        guard.devices.get(device_id).cloned()
    }

    /// Register a new device or update an existing device's metadata.
    pub fn register_or_update(
        &self,
        device_id: &str,
        display_name: &str,
        pairing_token: &str,
        adb_serial: Option<String>,
    ) -> Result<PairedDevice, String> {
        let mut guard = self.store.write().unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let device = if let Some(existing) = guard.devices.get_mut(device_id) {
            existing.display_name = display_name.to_string();
            existing.pairing_token = pairing_token.to_string();
            existing.last_connected = now;
            if adb_serial.is_some() {
                existing.adb_serial = adb_serial;
            }
            existing.clone()
        } else {
            let new_dev = PairedDevice {
                device_id: device_id.to_string(),
                display_name: display_name.to_string(),
                pairing_token: pairing_token.to_string(),
                last_connected: now,
                adb_serial,
                is_paused: false,
            };
            guard.devices.insert(device_id.to_string(), new_dev.clone());
            new_dev
        };

        self.save_to_disk(&guard)?;
        log::info!("DeviceRegistry: Registered/Updated device '{}' ({})", display_name, device_id);
        Ok(device)
    }

    /// Update the last connected timestamp and ADB serial for a known device.
    pub fn update_last_connected(&self, device_id: &str, adb_serial: Option<String>) -> Result<(), String> {
        let mut guard = self.store.write().unwrap();
        if let Some(dev) = guard.devices.get_mut(device_id) {
            dev.last_connected = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            if adb_serial.is_some() {
                dev.adb_serial = adb_serial;
            }
            self.save_to_disk(&guard)?;
        }
        Ok(())
    }

    /// Set the paused state for a specific device.
    pub fn set_paused(&self, device_id: &str, is_paused: bool) -> Result<bool, String> {
        let mut guard = self.store.write().unwrap();
        if let Some(dev) = guard.devices.get_mut(device_id) {
            dev.is_paused = is_paused;
            self.save_to_disk(&guard)?;
            log::info!("DeviceRegistry: Set paused={} for device {}", is_paused, device_id);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Forget/remove a device from the registry.
    /// Returns the removed device (including its last known ADB serial) if found.
    pub fn forget(&self, device_id: &str) -> Result<Option<PairedDevice>, String> {
        let mut guard = self.store.write().unwrap();
        let removed = guard.devices.remove(device_id);
        if removed.is_some() {
            self.save_to_disk(&guard)?;
            log::info!("DeviceRegistry: Forgot device {}", device_id);
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_device_registry_lifecycle() {
        let temp_dir = std::env::temp_dir();
        let test_file = temp_dir.join(format!("test_devices_{}.json", std::process::id()));
        let _ = fs::remove_file(&test_file);

        let registry = DeviceRegistry::with_path(&test_file);
        assert_eq!(registry.list().len(), 0);

        // Register device 1
        let dev1 = registry
            .register_or_update(
                "dev-uuid-1",
                "Pixel 8",
                "token_123",
                Some("serial_abc".to_string()),
            )
            .unwrap();
        assert_eq!(dev1.display_name, "Pixel 8");
        assert_eq!(dev1.is_paused, false);

        // Register device 2
        let _ = registry
            .register_or_update(
                "dev-uuid-2",
                "Galaxy S23",
                "token_456",
                Some("serial_xyz".to_string()),
            )
            .unwrap();

        assert_eq!(registry.list().len(), 2);

        // Pause dev1
        assert!(registry.set_paused("dev-uuid-1", true).unwrap());
        let fetched1 = registry.get("dev-uuid-1").unwrap();
        assert_eq!(fetched1.is_paused, true);

        // Forget dev2
        let forgotten = registry.forget("dev-uuid-2").unwrap();
        assert!(forgotten.is_some());
        assert_eq!(forgotten.unwrap().adb_serial, Some("serial_xyz".to_string()));
        assert_eq!(registry.list().len(), 1);

        // Clean up
        let _ = fs::remove_file(&test_file);
    }
}
