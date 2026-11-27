//! Desktop UI Dashboard module using tao windowing and wry Edge WebView2.

use crate::devices::PairedDevice;
use crate::icon;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use tao::dpi::LogicalSize;
use tao::event_loop::EventLoop;
#[cfg(target_os = "windows")]
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Icon as WindowIcon, Window, WindowBuilder};
use wry::{WebView, WebViewBuilder};

const HTML_CONTENT: &str = include_str!("../../ui/index.html");
const CSS_CONTENT: &str = include_str!("../../ui/styles.css");
const JS_CONTENT: &str = include_str!("../../ui/app.js");

/// User actions received from the webview UI.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type")]
pub enum UiAction {
    #[serde(rename = "ui_ready")]
    UiReady,
    #[serde(rename = "toggle_active")]
    ToggleActive { active: bool },
    #[serde(rename = "toggle_autostart")]
    ToggleAutoStart { enabled: bool },
    #[serde(rename = "toggle_device_paused")]
    ToggleDevicePaused { device_id: String },
    #[serde(rename = "forget_device")]
    ForgetDevice { device_id: String },
    #[serde(rename = "open_backup_dir")]
    OpenBackupDir,
    #[serde(rename = "open_log_file")]
    OpenLogFile,
    #[serde(rename = "recopy_image")]
    RecopyImage { src: String },
    #[serde(rename = "minimize_window")]
    MinimizeWindow,
    #[serde(rename = "hide_window")]
    HideWindow,
    #[serde(rename = "refresh_devices")]
    RefreshDevices,
    #[serde(rename = "exit_app")]
    ExitApp,
}

/// Events broadcasted from Rust backend to webview UI.
#[allow(dead_code)]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum UiEvent {
    #[serde(rename = "init_state")]
    InitState {
        paired_devices: Vec<PairedDevice>,
        active_device_ids: Vec<String>,
        is_active: bool,
        auto_start: bool,
    },
    #[serde(rename = "device_connected")]
    DeviceConnected {
        device_id: String,
        device_name: String,
    },
    #[serde(rename = "device_disconnected")]
    DeviceDisconnected {
        device_id: String,
    },
    #[serde(rename = "devices_updated")]
    DevicesUpdated {
        devices: Vec<PairedDevice>,
        active_device_ids: Vec<String>,
    },
    #[serde(rename = "screenshot_received")]
    ScreenshotReceived {
        device_name: String,
        latency_ms: u64,
        image_src: String,
        size_bytes: usize,
        size_formatted: String,
        dimensions: ImageDimensions,
    },
    #[serde(rename = "sync_state_changed")]
    SyncStateChanged {
        active: bool,
    },
    #[serde(rename = "log")]
    Log {
        level: String,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageDimensions {
    pub width: u32,
    pub height: u32,
}

/// Bridge wrapping Tao Window and Wry WebView.
pub struct UiManager {
    window: Window,
    webview: Arc<Mutex<Option<WebView>>>,
}

impl UiManager {
    /// Creates the dashboard window and webview within the provided tao EventLoop.
    pub fn new(
        event_loop: &EventLoop<()>,
        action_tx: Sender<UiAction>,
    ) -> Result<Self, String> {
        let window_icon = WindowIcon::from_rgba(icon::generate_rgba(32), 32, 32).ok();
        let taskbar_icon = WindowIcon::from_rgba(icon::generate_rgba(64), 64, 64).ok();

        let mut builder = WindowBuilder::new()
            .with_title("SnapPaste Dashboard")
            .with_inner_size(LogicalSize::new(960.0, 680.0))
            .with_min_inner_size(LogicalSize::new(760.0, 540.0))
            .with_decorations(true)
            .with_visible(true)
            .with_window_icon(window_icon);

        #[cfg(target_os = "windows")]
        {
            builder = builder.with_taskbar_icon(taskbar_icon);
        }

        let window = builder
            .build(event_loop)
            .map_err(|e| format!("Failed to create window: {}", e))?;

        // Assemble standalone bundled HTML with inlined CSS & JS
        let bundled_html = HTML_CONTENT
            .replace(
                r#"<link rel="stylesheet" href="styles.css">"#,
                &format!("<style>\n{}\n</style>", CSS_CONTENT),
            )
            .replace(
                r#"<script src="app.js"></script>"#,
                &format!("<script>\n{}\n</script>", JS_CONTENT),
            );

        let webview_holder: Arc<Mutex<Option<WebView>>> = Arc::new(Mutex::new(None));
        let tx_clone = action_tx.clone();

        let webview = WebViewBuilder::new()
            .with_html(bundled_html)
            .with_devtools(cfg!(debug_assertions))
            .with_ipc_handler(move |req: wry::http::Request<String>| {
                let req_body = req.body().as_str();
                if let Ok(action) = serde_json::from_str::<UiAction>(req_body) {
                    let _ = tx_clone.send(action);
                } else {
                    log::warn!("Unknown IPC request received from UI: {}", req_body);
                }
            })
            .build(&window)
            .map_err(|e| format!("Failed to build WebView: {}", e))?;

        *webview_holder.lock().unwrap() = Some(webview);

        Ok(Self {
            window,
            webview: webview_holder,
        })
    }

    /// Shows and focuses the dashboard window.
    pub fn show(&self) {
        self.window.set_visible(true);
        self.window.set_minimized(false);
        self.window.set_focus();
    }

    /// Hides the window to tray.
    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    /// Minimizes the window.
    pub fn minimize(&self) {
        self.window.set_minimized(true);
    }

    /// Checks if the window is currently visible.
    #[allow(dead_code)]
    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    /// Dispatches an event to the JavaScript runtime.
    pub fn send_event(&self, event: &UiEvent) {
        if let Ok(json_str) = serde_json::to_string(event) {
            let script = format!("window.onRustEvent && window.onRustEvent({});", json_str);
            if let Ok(guard) = self.webview.lock() {
                if let Some(ref wv) = *guard {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }
    }
}
