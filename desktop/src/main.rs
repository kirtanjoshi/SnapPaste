#![windows_subsystem = "windows"]

//! SnapPaste Desktop — main entry point with multi-device support and modern Webview UI Dashboard.

mod adb;
mod clipboard;
mod connection;
mod devices;
mod icon;
mod logging;
mod protocol;
mod settings;
mod transfer;
mod tray;
mod ui;

use adb::ADBManager;
use clipboard::ClipboardService;
use connection::{ConnectionRunner, DeviceSessionEvent};
use devices::DeviceRegistry;
use logging::RotatingLogger;
use settings::SettingsService;
use tray::{TrayEvent, TrayService};
use ui::{UiAction, UiEvent, UiManager};

use base64::Engine;
use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};

fn main() {
    // 1. Change current working directory to the executable's parent directory
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            let _ = std::env::set_current_dir(exe_dir);
        }
    }

    let start_time = Instant::now();

    // 2. Initialize rotating logger
    if let Err(e) = RotatingLogger::init(log::LevelFilter::Info) {
        eprintln!("Failed to initialize logging: {}", e);
    }

    log::info!("==========================================");
    log::info!("Starting SnapPaste Desktop utility (Multi-Device Protocol v2 + Modern Dashboard)...");

    // Enforce single instance via named mutex
    let mutex_name = windows::core::w!("Global\\SnapPasteSingleInstanceMutex");
    let _mutex_handle = unsafe {
        match windows::Win32::System::Threading::CreateMutexW(None, true, mutex_name) {
            Ok(handle) => {
                if windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
                    log::warn!("Another instance of SnapPaste is already running. Exiting...");
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                    return;
                }
                Some(handle)
            }
            Err(e) => {
                log::error!("Failed to create single-instance mutex: {}. Continuing anyway...", e);
                None
            }
        }
    };

    // 3. Load Settings & Device Registry
    let settings_service = SettingsService::new();
    let mut settings = settings_service.load();
    log::info!("Settings loaded: {:?}", settings);

    let registry = DeviceRegistry::new();
    log::info!("DeviceRegistry loaded ({} paired devices)", registry.list().len());

    // Synchronize Windows Startup Registry
    let _ = set_startup_registration(settings.auto_start);

    // 4. Initialize ClipboardService
    let clipboard_service = match ClipboardService::new() {
        Ok(service) => Arc::new(service),
        Err(e) => {
            log::error!("CRITICAL: ClipboardService initialization failed: {}", e);
            return;
        }
    };

    // 5. Initialize Shared State & ADB Manager
    let is_active = Arc::new(AtomicBool::new(true));
    let is_running = Arc::new(AtomicBool::new(true));
    let adb_manager = Arc::new(ADBManager::new(9999, 9999));

    // 6. Setup Channels
    let main_thread_id = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let (tray_tx, tray_rx) = mpsc::channel();
    let (session_event_tx, session_event_rx) = mpsc::channel();
    let (ui_action_tx, ui_action_rx) = mpsc::channel();
    let (ui_event_tx, ui_event_rx) = mpsc::channel();

    let initial_paired = registry.list();
    let active_device_ids = Arc::new(std::sync::Mutex::new(HashSet::<String>::new()));

    // 7. Setup System Tray
    let tray_service = match TrayService::new(
        tray_tx,
        settings.auto_start,
        main_thread_id,
        &initial_paired,
        &[],
    ) {
        Ok(t) => Arc::new(t),
        Err(e) => {
            log::error!("CRITICAL: TrayService initialization failed: {}", e);
            return;
        }
    };

    // 8. Create Tao EventLoop and Web-based Dashboard UI
    let event_loop = EventLoop::new();
    let ui_manager = match UiManager::new(&event_loop, ui_action_tx) {
        Ok(mgr) => Arc::new(mgr),
        Err(e) => {
            log::error!("CRITICAL: Failed to create Dashboard UI: {}", e);
            return;
        }
    };

    // 9. Spawn Multi-Device ConnectionRunner
    let runner = ConnectionRunner::new(
        9999,
        Arc::clone(&adb_manager),
        registry.clone(),
        Arc::clone(&clipboard_service),
        Arc::clone(&is_active),
        Some(session_event_tx),
        Some(ui_event_tx),
    );
    runner.start(Arc::clone(&is_running));

    let elapsed = start_time.elapsed().as_millis();
    log::info!("[Performance] Cold startup with GUI completed in {} ms.", elapsed);

    // 10. Tao Event Loop (Handles Window, Tray, Device Session, and UI IPC events)
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(40));

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                log::info!("Dashboard window close requested. Hiding window to system tray...");
                ui_manager.hide();
            }
            Event::MainEventsCleared => {
                let mut menu_needs_refresh = false;

                // A. Process Device Connection Session Events
                while let Ok(event) = session_event_rx.try_recv() {
                    let mut set = active_device_ids.lock().unwrap();
                    match event {
                        DeviceSessionEvent::DeviceConnected { device_id, display_name } => {
                            log::info!("Main thread: Device connected: '{}' ({})", display_name, device_id);
                            set.insert(device_id);
                            let paired = registry.list();
                            let active_list: Vec<String> = set.iter().cloned().collect();
                            ui_manager.send_event(&UiEvent::DevicesUpdated {
                                devices: paired,
                                active_device_ids: active_list,
                            });
                            menu_needs_refresh = true;
                        }
                        DeviceSessionEvent::DeviceDisconnected { device_id } => {
                            log::info!("Main thread: Device disconnected: {}", device_id);
                            set.remove(&device_id);
                            let paired = registry.list();
                            let active_list: Vec<String> = set.iter().cloned().collect();
                            ui_manager.send_event(&UiEvent::DevicesUpdated {
                                devices: paired,
                                active_device_ids: active_list,
                            });
                            menu_needs_refresh = true;
                        }
                    }
                }

                // B. Process UI Telemetry Events (e.g. Screenshot received with latency and thumbnail)
                while let Ok(event) = ui_event_rx.try_recv() {
                    ui_manager.send_event(&event);
                }

                // C. Process UI Action Requests (from Webview JS)
                while let Ok(action) = ui_action_rx.try_recv() {
                    match action {
                        UiAction::UiReady => {
                            let paired = registry.list();
                            let active_list: Vec<String> = active_device_ids
                                .lock()
                                .unwrap()
                                .iter()
                                .cloned()
                                .collect();
                            ui_manager.send_event(&UiEvent::InitState {
                                paired_devices: paired,
                                active_device_ids: active_list,
                                is_active: is_active.load(Ordering::Relaxed),
                                auto_start: settings.auto_start,
                            });
                        }
                        UiAction::ToggleActive { active } => {
                            is_active.store(active, Ordering::Relaxed);
                            log::info!("UI: Global sync active toggled to: {}", active);
                            ui_manager.send_event(&UiEvent::SyncStateChanged { active });
                            menu_needs_refresh = true;
                        }
                        UiAction::ToggleAutoStart { enabled } => {
                            settings.auto_start = enabled;
                            log::info!("UI: Auto-start toggled to {}", enabled);
                            let _ = settings_service.save(&settings);
                            let _ = set_startup_registration(settings.auto_start);
                            menu_needs_refresh = true;
                        }
                        UiAction::ToggleDevicePaused { device_id } => {
                            if let Some(dev) = registry.get(&device_id) {
                                let new_paused = !dev.is_paused;
                                let _ = registry.set_paused(&device_id, new_paused);
                                log::info!("UI: Device {}: toggled paused={}", device_id, new_paused);
                                let paired = registry.list();
                                let active_list: Vec<String> = active_device_ids
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .cloned()
                                    .collect();
                                ui_manager.send_event(&UiEvent::DevicesUpdated {
                                    devices: paired,
                                    active_device_ids: active_list,
                                });
                                menu_needs_refresh = true;
                            }
                        }
                        UiAction::ForgetDevice { device_id } => {
                            log::info!("UI: Forgetting device {}", device_id);
                            if let Ok(Some(dev)) = registry.forget(&device_id) {
                                if let Some(serial) = dev.adb_serial {
                                    adb_manager.clear_forward_for_device(&serial);
                                }
                                active_device_ids.lock().unwrap().remove(&device_id);
                                let paired = registry.list();
                                let active_list: Vec<String> = active_device_ids
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .cloned()
                                    .collect();
                                ui_manager.send_event(&UiEvent::DevicesUpdated {
                                    devices: paired,
                                    active_device_ids: active_list,
                                });
                                menu_needs_refresh = true;
                            }
                        }
                        UiAction::OpenBackupDir => {
                            if let Ok(profile_dir) = std::env::var("USERPROFILE") {
                                let mut path = std::path::PathBuf::from(profile_dir);
                                path.push("Pictures");
                                path.push("SnapPaste");
                                let _ = std::fs::create_dir_all(&path);
                                let mut cmd = Command::new("explorer.exe");
                                cmd.creation_flags(adb::CREATE_NO_WINDOW);
                                let _ = cmd.arg(path).spawn();
                            }
                        }
                        UiAction::OpenLogFile => {
                            let mut cmd = Command::new("notepad.exe");
                            cmd.creation_flags(adb::CREATE_NO_WINDOW);
                            let _ = cmd.arg("app.log").spawn();
                        }
                        UiAction::RecopyImage { src } => {
                            if let Some(b64) = src.strip_prefix("data:image/png;base64,") {
                                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                    clipboard_service.copy_png(bytes, 0);
                                    log::info!("Re-copied selected screenshot to clipboard.");
                                }
                            }
                        }
                        UiAction::MinimizeWindow => {
                            ui_manager.minimize();
                        }
                        UiAction::HideWindow => {
                            ui_manager.hide();
                        }
                        UiAction::RefreshDevices => {
                            log::info!("UI: Refreshing and re-scanning ADB devices...");
                            let devices = adb_manager.list_devices();
                            for info in devices {
                                if info.status == adb::DeviceStatus::Device {
                                    log::info!("Configuring attached device: {}", info.serial);
                                    let _ = adb_manager.setup_forward_for_device(&info.serial);
                                    adb_manager.grant_required_permissions_for_device(&info.serial);
                                    adb_manager.start_service_for_device(&info.serial);
                                }
                            }
                            let paired = registry.list();
                            let active_list: Vec<String> = active_device_ids
                                .lock()
                                .unwrap()
                                .iter()
                                .cloned()
                                .collect();
                            ui_manager.send_event(&UiEvent::DevicesUpdated {
                                devices: paired,
                                active_device_ids: active_list,
                            });
                            menu_needs_refresh = true;
                        }
                        UiAction::ExitApp => {
                            log::info!("UI Exit requested. Shutting down gracefully...");
                            is_running.store(false, Ordering::Relaxed);
                            clipboard_service.shutdown();
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                }

                // D. Process Tray Menu Events
                while let Ok(event) = tray_rx.try_recv() {
                    match event {
                        TrayEvent::OpenDashboard => {
                            log::info!("Tray: Open dashboard clicked.");
                            ui_manager.show();
                        }
                        TrayEvent::ToggleActive => {
                            let active = !is_active.load(Ordering::Relaxed);
                            is_active.store(active, Ordering::Relaxed);
                            log::info!("Tray: Toggled global active state to: {}", active);
                            ui_manager.send_event(&UiEvent::SyncStateChanged { active });
                            menu_needs_refresh = true;
                        }
                        TrayEvent::ToggleAutoStart => {
                            settings.auto_start = !settings.auto_start;
                            log::info!("Tray: Toggled Auto-start to {}", settings.auto_start);
                            let _ = settings_service.save(&settings);
                            let _ = set_startup_registration(settings.auto_start);
                            let paired = registry.list();
                            let active_list: Vec<String> = active_device_ids
                                .lock()
                                .unwrap()
                                .iter()
                                .cloned()
                                .collect();
                            ui_manager.send_event(&UiEvent::InitState {
                                paired_devices: paired,
                                active_device_ids: active_list,
                                is_active: is_active.load(Ordering::Relaxed),
                                auto_start: settings.auto_start,
                            });
                            menu_needs_refresh = true;
                        }
                        TrayEvent::ToggleDevicePaused(device_id) => {
                            if let Some(dev) = registry.get(&device_id) {
                                let new_paused = !dev.is_paused;
                                let _ = registry.set_paused(&device_id, new_paused);
                                log::info!("Tray: Device {}: toggled paused={}", device_id, new_paused);
                                let paired = registry.list();
                                let active_list: Vec<String> = active_device_ids
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .cloned()
                                    .collect();
                                ui_manager.send_event(&UiEvent::DevicesUpdated {
                                    devices: paired,
                                    active_device_ids: active_list,
                                });
                                menu_needs_refresh = true;
                            }
                        }
                        TrayEvent::ForgetDevice(device_id) => {
                            log::info!("Tray: Forgetting device {}", device_id);
                            if let Ok(Some(dev)) = registry.forget(&device_id) {
                                if let Some(serial) = dev.adb_serial {
                                    adb_manager.clear_forward_for_device(&serial);
                                }
                                active_device_ids.lock().unwrap().remove(&device_id);
                                let paired = registry.list();
                                let active_list: Vec<String> = active_device_ids
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .cloned()
                                    .collect();
                                ui_manager.send_event(&UiEvent::DevicesUpdated {
                                    devices: paired,
                                    active_device_ids: active_list,
                                });
                                menu_needs_refresh = true;
                            }
                        }
                        TrayEvent::OpenLogs => {
                            log::info!("Tray: Opening logs file...");
                            if std::fs::copy("app.log", "app_view.log").is_ok() {
                                let mut cmd = Command::new("notepad.exe");
                                cmd.creation_flags(adb::CREATE_NO_WINDOW);
                                let _ = cmd.arg("app_view.log").spawn();
                            } else {
                                let mut cmd = Command::new("notepad.exe");
                                cmd.creation_flags(adb::CREATE_NO_WINDOW);
                                let _ = cmd.arg("app.log").spawn();
                            }
                        }
                        TrayEvent::Exit => {
                            log::info!("Tray Exit clicked. Shutting down gracefully...");
                            is_running.store(false, Ordering::Relaxed);
                            clipboard_service.shutdown();
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                }

                if menu_needs_refresh {
                    let paired = registry.list();
                    let active_list: Vec<String> = active_device_ids
                        .lock()
                        .unwrap()
                        .iter()
                        .cloned()
                        .collect();
                    tray_service.refresh_menu(
                        &paired,
                        &active_list,
                        is_active.load(Ordering::Relaxed),
                        settings.auto_start,
                    );
                }
            }
            _ => {}
        }
    });
}

/// Helper function to configure or remove Windows Startup Registry registration.
fn set_startup_registration(enabled: bool) -> Result<(), String> {
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Failed to get current executable path: {}", e))?;
    let exe_str = exe_path.to_str()
        .ok_or_else(|| "Invalid UTF-8 path".to_string())?;

    let cmd_str = if enabled {
        format!(
            "Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run' -Name 'SnapPaste' -Value '\"{}\"'",
            exe_str
        )
    } else {
        "Remove-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run' -Name 'SnapPaste' -ErrorAction SilentlyContinue".to_string()
    };

    let status = Command::new("powershell")
        .creation_flags(adb::CREATE_NO_WINDOW)
        .arg("-Command")
        .arg(&cmd_str)
        .status()
        .map_err(|e| format!("Failed to run powershell: {}", e))?;

    if status.success() {
        log::info!("Successfully synchronized Windows Startup Registry (Enabled: {}).", enabled);
        Ok(())
    } else {
        Err("Registry update command failed".to_string())
    }
}
