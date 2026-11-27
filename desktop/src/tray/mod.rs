//! System tray service supporting paired devices submenu and per-device controls.

use crate::devices::PairedDevice;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use tray_icon::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    Icon, TrayIcon, TrayIconBuilder,
};

/// Events emitted by the system tray interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    /// Open / restore the Dashboard window.
    OpenDashboard,
    /// Toggle global active On/Off state.
    ToggleActive,
    /// Toggle Auto-start preference.
    ToggleAutoStart,
    /// Open the logs file.
    OpenLogs,
    /// Toggle paused state for a specific device.
    ToggleDevicePaused(String),
    /// Forget/unpair a device.
    ForgetDevice(String),
    /// Exit the application.
    Exit,
}

/// System tray management service.
pub struct TrayService {
    tray_icon: Arc<Mutex<TrayIcon>>,
    auto_start_checked: Arc<Mutex<bool>>,
    globally_active: Arc<Mutex<bool>>,
}


impl TrayService {
    /// Creates and displays the system tray icon.
    pub fn new(
        event_tx: Sender<TrayEvent>,
        auto_start_initial: bool,
        main_thread_id: u32,
        paired_devices: &[PairedDevice],
        active_device_ids: &[String],
    ) -> Result<Self, String> {
        let auto_start_checked = Arc::new(Mutex::new(auto_start_initial));
        let globally_active = Arc::new(Mutex::new(true));

        let initial_menu = Self::build_menu(
            true,
            auto_start_initial,
            paired_devices,
            active_device_ids,
        );

        // Generate 32x32 SnapPaste app icon (shared with window title bar & taskbar)
        let icon_size = 32;
        let rgba = crate::icon::generate_rgba(icon_size);

        let icon = Icon::from_rgba(rgba, icon_size, icon_size)
            .map_err(|e| format!("Failed to create icon pixels: {}", e))?;

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(initial_menu))
            .with_tooltip("SnapPaste — Instant Android screenshot streamer")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("Failed to build tray icon: {}", e))?;

        let tray_icon_arc = Arc::new(Mutex::new(tray_icon));

        // Spawn a thread to monitor menu click events and tray icon events
        let event_tx_clone = event_tx.clone();
        std::thread::Builder::new()
            .name("TrayEventsThread".to_string())
            .spawn(move || {
                let menu_channel = tray_icon::menu::MenuEvent::receiver();
                let tray_channel = tray_icon::TrayIconEvent::receiver();

                loop {
                    // 1. Process Menu Events
                    if let Ok(event) = menu_channel.try_recv() {
                        let id = event.id.0.as_str();
                        let tray_event = if id == "open_dashboard" {
                            Some(TrayEvent::OpenDashboard)
                        } else if id == "active_toggle" {
                            Some(TrayEvent::ToggleActive)
                        } else if id == "auto_start" {
                            Some(TrayEvent::ToggleAutoStart)
                        } else if id == "open_logs" {
                            Some(TrayEvent::OpenLogs)
                        } else if id == "exit" {
                            Some(TrayEvent::Exit)
                        } else if let Some(device_id) = id.strip_prefix("toggle_pause_") {
                            Some(TrayEvent::ToggleDevicePaused(device_id.to_string()))
                        } else if let Some(device_id) = id.strip_prefix("forget_") {
                            Some(TrayEvent::ForgetDevice(device_id.to_string()))
                        } else {
                            None
                        };

                        if let Some(ev) = tray_event {
                            if event_tx_clone.send(ev).is_ok() {
                                unsafe {
                                    let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                                        main_thread_id,
                                        windows::Win32::UI::WindowsAndMessaging::WM_USER + 2,
                                        windows::Win32::Foundation::WPARAM(0),
                                        windows::Win32::Foundation::LPARAM(0),
                                    );
                                }
                            }
                        }
                    }

                    // 2. Process Left Click Tray Icon Events
                    if let Ok(event) = tray_channel.try_recv() {
                        if let tray_icon::TrayIconEvent::Click {
                            button: tray_icon::MouseButton::Left,
                            ..
                        } = event
                        {
                            if event_tx_clone.send(TrayEvent::OpenDashboard).is_ok() {
                                unsafe {
                                    let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                                        main_thread_id,
                                        windows::Win32::UI::WindowsAndMessaging::WM_USER + 2,
                                        windows::Win32::Foundation::WPARAM(0),
                                        windows::Win32::Foundation::LPARAM(0),
                                    );
                                }
                            }
                        }
                    }

                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            })
            .map_err(|e| format!("Failed to start tray events thread: {}", e))?;

        Ok(Self {
            tray_icon: tray_icon_arc,
            auto_start_checked,
            globally_active,
        })
    }

    /// Rebuilds the menu structure with current devices and connection states.
    fn build_menu(
        is_active: bool,
        auto_start: bool,
        paired_devices: &[PairedDevice],
        active_device_ids: &[String],
    ) -> Menu {
        let tray_menu = Menu::new();

        // 1. Open Dashboard & Status Label
        let open_dash_item = MenuItem::with_id("open_dashboard", "Open SnapPaste Dashboard", true, None);
        let _ = tray_menu.append(&open_dash_item);
        let _ = tray_menu.append(&PredefinedMenuItem::separator());

        let active_count = active_device_ids.len();
        let status_text = if !is_active {
            "○ Status: Paused".to_string()
        } else if active_count == 0 {
            "● Status: Watching ADB...".to_string()
        } else if active_count == 1 {
            "● Status: 1 device connected".to_string()
        } else {
            format!("● Status: {} devices connected", active_count)
        };

        let status_item = MenuItem::with_id("status_label", status_text, false, None);
        let _ = tray_menu.append(&status_item);
        let _ = tray_menu.append(&PredefinedMenuItem::separator());

        // 2. Global Active Toggle
        let active_item = CheckMenuItem::with_id("active_toggle", "Sync Enabled", true, is_active, None);
        let _ = tray_menu.append(&active_item);

        // 3. Paired Devices Submenu
        let paired_submenu = Submenu::with_id("paired_devices_submenu", "Paired Devices", true);
        if paired_devices.is_empty() {
            let empty_item = MenuItem::with_id("no_devices", "(No paired devices yet)", false, None);
            let _ = paired_submenu.append(&empty_item);
        } else {
            for device in paired_devices {
                let is_connected = active_device_ids.iter().any(|id| id == &device.device_id);
                let status_icon = if is_connected { "●" } else { "○" };
                let conn_str = if is_connected { "Connected" } else { "Disconnected" };
                let device_label = format!("{} {} ({})", status_icon, device.display_name, conn_str);

                let device_submenu = Submenu::new(&device_label, true);

                // Per-device Sync toggle
                let toggle_id = format!("toggle_pause_{}", device.device_id);
                let sync_item = CheckMenuItem::with_id(&toggle_id, "Device Enabled", true, !device.is_paused, None);
                let _ = device_submenu.append(&sync_item);

                // Forget device action
                let forget_id = format!("forget_{}", device.device_id);
                let forget_item = MenuItem::with_id(&forget_id, "Forget Device", true, None);
                let _ = device_submenu.append(&forget_item);

                let _ = paired_submenu.append(&device_submenu);
            }
        }
        let _ = tray_menu.append(&paired_submenu);
        let _ = tray_menu.append(&PredefinedMenuItem::separator());

        // 4. Options
        let auto_start_item = CheckMenuItem::with_id("auto_start", "Start with Windows", true, auto_start, None);
        let _ = tray_menu.append(&auto_start_item);

        let logs_item = MenuItem::with_id("open_logs", "View Application Logs", true, None);
        let _ = tray_menu.append(&logs_item);

        let _ = tray_menu.append(&PredefinedMenuItem::separator());

        // 5. Exit Action
        let exit_item = MenuItem::with_id("exit", "Exit", true, None);
        let _ = tray_menu.append(&exit_item);

        tray_menu
    }

    /// Re-renders the entire system tray menu when devices or connection states change.
    pub fn refresh_menu(
        &self,
        paired_devices: &[PairedDevice],
        active_device_ids: &[String],
        is_active: bool,
        auto_start: bool,
    ) {
        *self.globally_active.lock().unwrap() = is_active;
        *self.auto_start_checked.lock().unwrap() = auto_start;

        let new_menu = Self::build_menu(is_active, auto_start, paired_devices, active_device_ids);
        if let Ok(tray) = self.tray_icon.lock() {
            tray.set_menu(Some(Box::new(new_menu)));
        }
    }

}
