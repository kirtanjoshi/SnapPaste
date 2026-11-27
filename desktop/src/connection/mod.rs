mod server;

pub use server::{read_packet, write_packet};

use std::collections::HashMap;
use std::fmt;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::adb::{ADBManager, AdbDeviceEvent, DeviceStatus};
use crate::clipboard::ClipboardService;
use crate::devices::DeviceRegistry;
use crate::protocol::{AuthPayload, HelloPayload, Packet, PacketType};
use crate::transfer::ImageTransferService;

/// States of the SnapPaste connection state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    DeviceFound,
    AdbReady,
    ForwardReady,
    TcpConnected,
    Authenticated,
    Idle,
    ReceivingImage,
    UpdatingClipboard,
}

impl fmt::Display for ConnectionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// Events that trigger state transitions.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionEvent {
    /// Device connected and detected via ADB.
    DeviceDetected,
    /// ADB handshake or authorization succeeded.
    AdbAuthorized,
    /// ADB port forward command executed successfully.
    ForwardEstablished,
    /// TCP socket client connected.
    TcpClientConnected,
    /// Authentication/Pairing succeeded.
    AuthSuccess,
    /// Transition from authenticated state to waiting state.
    EnterIdle,
    /// START_IMAGE packet received.
    StartImageReceived,
    /// END_IMAGE or CANCEL packet received / transfer finished.
    TransferFinished,
    /// Clipboard operation completed or failed/busy recovery completed.
    ClipboardUpdated,

    // --- Recovery Edges ---
    /// USB unplugged / device disconnected at any point.
    UsbUnplugged,
    /// ADB server crashed or restart needed.
    AdbServerDeath,
    /// TCP connection timeout or PING-PONG heartbeat failure.
    TcpTimeout,
    /// Pairing token rejected or authentication failed.
    AuthFailure,
    /// Windows clipboard lock or write error.
    ClipboardBusy,
    /// Image transfer interrupted or cancelled.
    StreamCancelled,
}

impl fmt::Display for ConnectionEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// Manages state machine transitions for an individual connection.
#[derive(Debug, Clone)]
pub struct ConnectionManager {
    state: ConnectionState,
}

impl ConnectionManager {
    /// Creates a new `ConnectionManager` initialized to `Disconnected`.
    pub fn new() -> Self {
        Self {
            state: ConnectionState::Disconnected,
        }
    }

    /// Gets the current state of the connection.
    #[allow(dead_code)]
    pub fn state(&self) -> ConnectionState {
        self.state
    }

    /// Explicit transition table that maps `(current_state, event) -> next_state`.
    pub fn transition(&mut self, event: ConnectionEvent) -> Result<ConnectionState, String> {
        let current = self.state;

        // Global override: USB Unplugged transitions back to Disconnected from any state
        if event == ConnectionEvent::UsbUnplugged {
            let next = ConnectionState::Disconnected;
            if current != next {
                log::info!("[State Transition] {} --({})--> {}", current, event, next);
                self.state = next;
            }
            return Ok(self.state);
        }

        // Global override: ADB Server Death forces re-negotiation from ADB_READY
        if event == ConnectionEvent::AdbServerDeath {
            let next = ConnectionState::AdbReady;
            log::info!("[State Transition] {} --({})--> {}", current, event, next);
            self.state = next;
            return Ok(self.state);
        }

        // Global override: TCP Timeout/Heartbeat failure transitions back to ForwardReady
        if event == ConnectionEvent::TcpTimeout {
            let next = ConnectionState::ForwardReady;
            log::info!("[State Transition] {} --({})--> {}", current, event, next);
            self.state = next;
            return Ok(self.state);
        }

        // Explicit transition table lookup
        let next = match (current, event) {
            // Normal Flow
            (ConnectionState::Disconnected, ConnectionEvent::DeviceDetected) => ConnectionState::DeviceFound,
            (ConnectionState::DeviceFound, ConnectionEvent::AdbAuthorized) => ConnectionState::AdbReady,
            (ConnectionState::AdbReady, ConnectionEvent::ForwardEstablished) => ConnectionState::ForwardReady,
            (ConnectionState::ForwardReady, ConnectionEvent::TcpClientConnected) => ConnectionState::TcpConnected,
            (ConnectionState::TcpConnected, ConnectionEvent::AuthSuccess) => ConnectionState::Authenticated,
            (ConnectionState::Authenticated, ConnectionEvent::EnterIdle) => ConnectionState::Idle,
            (ConnectionState::Idle, ConnectionEvent::StartImageReceived) => ConnectionState::ReceivingImage,
            (ConnectionState::ReceivingImage, ConnectionEvent::TransferFinished) => ConnectionState::UpdatingClipboard,
            (ConnectionState::UpdatingClipboard, ConnectionEvent::ClipboardUpdated) => ConnectionState::Idle,

            // Recovery Edges
            (ConnectionState::TcpConnected, ConnectionEvent::AuthFailure) => ConnectionState::Disconnected,
            (ConnectionState::UpdatingClipboard, ConnectionEvent::ClipboardBusy) => ConnectionState::Idle,
            (ConnectionState::ReceivingImage, ConnectionEvent::StreamCancelled) => ConnectionState::Idle,
            (ConnectionState::Idle, ConnectionEvent::StreamCancelled) => ConnectionState::Idle,

            _ => {
                return Err(format!(
                    "Invalid transition attempt from state {} with event {}",
                    current, event
                ));
            }
        };

        log::info!("[State Transition] {} --({})--> {}", current, event, next);
        self.state = next;
        Ok(next)
    }
}

/// Notification emitted when active connected devices change.
#[derive(Debug, Clone)]
pub enum DeviceSessionEvent {
    DeviceConnected { device_id: String, display_name: String },
    DeviceDisconnected { device_id: String },
}

/// Multi-device concurrent connection manager.
pub struct ConnectionRunner {
    local_port: u16,
    adb: Arc<ADBManager>,
    registry: DeviceRegistry,
    clipboard_service: Arc<ClipboardService>,
    global_active: Arc<AtomicBool>,
    global_seq: Arc<AtomicU64>,
    active_sessions: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    session_event_tx: Option<mpsc::Sender<DeviceSessionEvent>>,
    ui_event_tx: Option<mpsc::Sender<crate::ui::UiEvent>>,
}

impl ConnectionRunner {
    /// Creates a new multi-device `ConnectionRunner`.
    pub fn new(
        local_port: u16,
        adb: Arc<ADBManager>,
        registry: DeviceRegistry,
        clipboard_service: Arc<ClipboardService>,
        global_active: Arc<AtomicBool>,
        session_event_tx: Option<mpsc::Sender<DeviceSessionEvent>>,
        ui_event_tx: Option<mpsc::Sender<crate::ui::UiEvent>>,
    ) -> Self {
        Self {
            local_port,
            adb,
            registry,
            clipboard_service,
            global_active,
            global_seq: Arc::new(AtomicU64::new(1)),
            active_sessions: Arc::new(Mutex::new(HashMap::new())),
            session_event_tx,
            ui_event_tx,
        }
    }

    /// Returns the number of currently connected active sessions.
    #[allow(dead_code)]
    pub fn active_connection_count(&self) -> usize {
        self.active_sessions.lock().unwrap().len()
    }

    /// Starts background loops for:
    /// 1. ADB device tracker (event-driven).
    /// 2. TCP master listener (accepts connections from any reverse-forwarded device).
    pub fn start(&self, is_running: Arc<AtomicBool>) {
        let (adb_tx, adb_rx) = mpsc::channel();
        let _tracker_handle = self.adb.start_device_tracker(adb_tx, Arc::clone(&is_running));

        // Background ADB Event Processor
        let adb_clone = Arc::clone(&self.adb);
        let is_running_adb = Arc::clone(&is_running);
        thread::Builder::new()
            .name("AdbEventProcessor".to_string())
            .spawn(move || {
                log::info!("ADB Event Processor started.");

                // Initial scan for devices already plugged in
                let initial_devices = adb_clone.list_devices();
                for info in initial_devices {
                    if info.status == DeviceStatus::Device {
                        log::info!("Initial scan configuring attached device: {}", info.serial);
                        let _ = adb_clone.setup_forward_for_device(&info.serial);
                        adb_clone.grant_required_permissions_for_device(&info.serial);
                        adb_clone.start_service_for_device(&info.serial);
                    }
                }

                while is_running_adb.load(Ordering::Relaxed) {
                    if let Ok(event) = adb_rx.recv_timeout(Duration::from_millis(500)) {
                        match event {
                            AdbDeviceEvent::DeviceChanged(info) => {
                                if info.status == DeviceStatus::Device {
                                    log::info!("Configuring attached device: {}", info.serial);
                                    let _ = adb_clone.setup_forward_for_device(&info.serial);
                                    adb_clone.grant_required_permissions_for_device(&info.serial);
                                    adb_clone.start_service_for_device(&info.serial);
                                }
                            }
                            AdbDeviceEvent::DeviceDisconnected(serial) => {
                                log::info!("ADB device detached: {}", serial);
                                adb_clone.clear_forward_for_device(&serial);
                            }
                        }
                    }
                }
            })
            .expect("Failed to spawn AdbEventProcessor thread");

        // Master TCP Listener Thread
        let local_port = self.local_port;
        let is_running_tcp = Arc::clone(&is_running);
        let registry = self.registry.clone();
        let clipboard_service = Arc::clone(&self.clipboard_service);
        let global_active = Arc::clone(&self.global_active);
        let global_seq = Arc::clone(&self.global_seq);
        let active_sessions = Arc::clone(&self.active_sessions);
        let session_event_tx = self.session_event_tx.clone();
        let ui_event_tx = self.ui_event_tx.clone();

        thread::Builder::new()
            .name("MasterTcpListener".to_string())
            .spawn(move || {
                let addr = format!("127.0.0.1:{}", local_port);
                log::info!("Master TCP listener binding to {}...", addr);

                let listener = match TcpListener::bind(&addr) {
                    Ok(l) => l,
                    Err(e) => {
                        log::error!("CRITICAL: Failed to bind master TCP listener on {}: {}", addr, e);
                        return;
                    }
                };

                let _ = listener.set_nonblocking(true);

                while is_running_tcp.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, client_addr)) => {
                            log::info!("Accepted new incoming client socket from {}", client_addr);

                            let session_registry = registry.clone();
                            let session_clipboard = Arc::clone(&clipboard_service);
                            let session_active = Arc::clone(&global_active);
                            let session_seq = Arc::clone(&global_seq);
                            let session_map = Arc::clone(&active_sessions);
                            let session_event_tx_clone = session_event_tx.clone();
                            let ui_event_tx_clone = ui_event_tx.clone();

                            // Spawn isolated session handler thread
                            thread::Builder::new()
                                .name(format!("SessionHandler-{}", client_addr.port()))
                                .spawn(move || {
                                    handle_client_session(
                                        stream,
                                        session_registry,
                                        session_clipboard,
                                        session_active,
                                        session_seq,
                                        session_map,
                                        session_event_tx_clone,
                                        ui_event_tx_clone,
                                    );
                                })
                                .expect("Failed to spawn session handler thread");
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(100));
                        }
                        Err(e) => {
                            log::error!("TCP accept error: {}", e);
                            thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
                log::info!("Master TCP listener thread stopped.");
            })
            .expect("Failed to spawn MasterTcpListener thread");
    }
}

/// Handles the full lifecycle of an individual client connection.
fn handle_client_session(
    mut stream: TcpStream,
    registry: DeviceRegistry,
    clipboard_service: Arc<ClipboardService>,
    global_active: Arc<AtomicBool>,
    global_seq: Arc<AtomicU64>,
    active_sessions: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    session_event_tx: Option<mpsc::Sender<DeviceSessionEvent>>,
    ui_event_tx: Option<mpsc::Sender<crate::ui::UiEvent>>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));

    let mut state_manager = ConnectionManager::new();
    state_manager.state = ConnectionState::ForwardReady;
    let _ = state_manager.transition(ConnectionEvent::TcpClientConnected);

    // 1. Handshake: Wait for HELLO packet (Protocol Version 2)
    log::info!("Waiting for HELLO packet...");
    let hello_pkt = match read_packet(&mut stream) {
        Ok(pkt) if pkt.packet_type == PacketType::Hello => pkt,
        Ok(pkt) => {
            log::warn!("Expected HELLO, received {:?}", pkt.packet_type);
            let _ = state_manager.transition(ConnectionEvent::AuthFailure);
            return;
        }
        Err(e) => {
            log::error!("Failed to read HELLO packet: {}", e);
            let _ = state_manager.transition(ConnectionEvent::TcpTimeout);
            return;
        }
    };

    let (device_id, display_name) = if let Ok(p) = serde_json::from_slice::<HelloPayload>(&hello_pkt.payload) {
        let dev_id = if p.device_id.trim().is_empty() { "android-device-1".to_string() } else { p.device_id.trim().to_string() };
        let dev_name = if p.device_name.trim().is_empty() { "Android Phone".to_string() } else { p.device_name.trim().to_string() };
        (dev_id, dev_name)
    } else {
        let raw = String::from_utf8_lossy(&hello_pkt.payload).trim().to_string();
        let name = if raw.is_empty() { "Android Phone".to_string() } else { raw };
        ("android-device-1".to_string(), name)
    };
    log::info!("Received HELLO from device: '{}' ({})", display_name, device_id);

    // 2. Handshake: Wait for AUTH packet
    log::info!("Waiting for AUTH packet...");
    let auth_pkt = match read_packet(&mut stream) {
        Ok(pkt) if pkt.packet_type == PacketType::Auth => pkt,
        Ok(pkt) => {
            log::warn!("Expected AUTH, received {:?}", pkt.packet_type);
            let _ = state_manager.transition(ConnectionEvent::AuthFailure);
            return;
        }
        Err(e) => {
            log::error!("Failed to read AUTH packet: {}", e);
            let _ = state_manager.transition(ConnectionEvent::TcpTimeout);
            return;
        }
    };

    let token = if let Ok(p) = serde_json::from_slice::<AuthPayload>(&auth_pkt.payload) {
        p.token.trim().to_string()
    } else {
        String::from_utf8_lossy(&auth_pkt.payload).trim().to_string()
    };

    // 3. TOFU (Trust-On-First-USB) Pairing & Authentication
    let authenticated = match registry.get(&device_id) {
        Some(paired) => {
            if paired.pairing_token.trim() == token {
                let _ = registry.update_last_connected(&device_id, None);
                true
            } else {
                log::warn!(
                    "Token mismatch for device {}. Stored: '{}', Received: '{}'",
                    device_id,
                    paired.pairing_token,
                    token
                );
                false
            }
        }
        None => {
            // First time connection: register device (TOFU)
            log::info!("Registering new paired device via TOFU: '{}' ({})", display_name, device_id);
            registry
                .register_or_update(&device_id, &display_name, &token, None)
                .is_ok()
        }
    };

    if !authenticated {
        log::error!("Authentication failed for device {}. Disconnecting.", device_id);
        let err_pkt = Packet::new(
            PacketType::Error,
            0,
            0,
            0,
            b"Authentication failed: pairing token mismatch".to_vec(),
        );
        let _ = write_packet(&mut stream, &err_pkt);
        let _ = state_manager.transition(ConnectionEvent::AuthFailure);
        return;
    }

    let _ = state_manager.transition(ConnectionEvent::AuthSuccess);
    let _ = state_manager.transition(ConnectionEvent::EnterIdle);

    // 4. Duplicate Session Teardown
    // If an existing session for this device_id is active, signal shutdown and remove it.
    let session_shutdown_flag = Arc::new(AtomicBool::new(false));
    {
        let mut map = active_sessions.lock().unwrap();
        if let Some(old_shutdown) = map.insert(device_id.clone(), Arc::clone(&session_shutdown_flag)) {
            log::info!("Duplicate session detected for device {}. Tearing down previous session.", device_id);
            old_shutdown.store(true, Ordering::Relaxed);
            thread::sleep(Duration::from_millis(50));
        }
    }

    if let Some(ref tx) = session_event_tx {
        let _ = tx.send(DeviceSessionEvent::DeviceConnected {
            device_id: device_id.clone(),
            display_name: display_name.clone(),
        });
    }

    // 5. Per-device ImageTransferService
    let device_active = Arc::new(AtomicBool::new(true));
    let mut transfer_service = ImageTransferService::new(
        Arc::clone(&clipboard_service),
        Arc::clone(&device_active),
        ui_event_tx.clone(),
        display_name.clone(),
    );

    // 6. Active Message Loop
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut last_activity = Instant::now();
    let mut last_ping = Instant::now();

    log::info!("DeviceSession active for '{}' ({})", display_name, device_id);

    while !session_shutdown_flag.load(Ordering::Relaxed) {
        // Sync active state (both global active & per-device not paused)
        let is_device_paused = registry.get(&device_id).map(|d| d.is_paused).unwrap_or(false);
        let overall_active = global_active.load(Ordering::Relaxed) && !is_device_paused;
        device_active.store(overall_active, Ordering::Relaxed);

        // Heartbeat PING every 5s
        if last_ping.elapsed() > Duration::from_secs(5) {
            let ping = Packet::new(PacketType::Ping, 0, 0, 0, vec![]);
            if let Err(e) = write_packet(&mut stream, &ping) {
                log::warn!("Device {}: Failed to send PING: {}", device_id, e);
                let _ = state_manager.transition(ConnectionEvent::TcpTimeout);
                break;
            }
            last_ping = Instant::now();
        }

        match read_packet(&mut stream) {
            Ok(pkt) => {
                last_activity = Instant::now();
                match pkt.packet_type {
                    PacketType::Pong => {
                        log::debug!("Device {}: Received PONG", device_id);
                    }
                    PacketType::Ping => {
                        let pong = Packet::new(PacketType::Pong, 0, pkt.image_id, pkt.sequence, vec![]);
                        let _ = write_packet(&mut stream, &pong);
                    }
                    PacketType::NewScreenshot => {
                        log::info!("Device {}: NEW_SCREENSHOT (ImageID={})", device_id, pkt.image_id);
                    }
                    PacketType::StartImage => {
                        let expected_size = if pkt.payload.len() >= 8 {
                            u64::from_le_bytes(pkt.payload[0..8].try_into().unwrap())
                        } else {
                            0
                        };

                        let current_seq = global_seq.fetch_add(1, Ordering::SeqCst);
                        let _ = state_manager.transition(ConnectionEvent::StartImageReceived);
                        transfer_service.start_image(pkt.image_id, expected_size, current_seq);
                    }
                    PacketType::Chunk => {
                        transfer_service.append_chunk(pkt.image_id, &pkt.payload);
                    }
                    PacketType::Cancel => {
                        transfer_service.cancel_transfer(pkt.image_id);
                        let _ = state_manager.transition(ConnectionEvent::StreamCancelled);
                    }
                    PacketType::EndImage => {
                        transfer_service.finalize_image(pkt.image_id);
                        let _ = state_manager.transition(ConnectionEvent::TransferFinished);
                        let _ = state_manager.transition(ConnectionEvent::ClipboardUpdated);
                    }
                    PacketType::Disconnect => {
                        log::info!("Device {}: Client requested clean disconnect", device_id);
                        break;
                    }
                    _ => {
                        log::debug!("Device {}: Unhandled packet type {:?}", device_id, pkt.packet_type);
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                // Inactivity timeout of 12 seconds
                if last_activity.elapsed() > Duration::from_secs(12) {
                    log::warn!("Device {}: Heartbeat timeout (>12s inactivity)", device_id);
                    let _ = state_manager.transition(ConnectionEvent::TcpTimeout);
                    break;
                }
            }
            Err(e) => {
                log::info!("Device {}: Connection closed ({})", device_id, e);
                break;
            }
        }
    }

    // Cleanup session
    transfer_service.reset();
    {
        let mut map = active_sessions.lock().unwrap();
        // Remove only if map still points to this session's shutdown flag
        if let Some(active_flag) = map.get(&device_id) {
            if Arc::ptr_eq(active_flag, &session_shutdown_flag) {
                map.remove(&device_id);
            }
        }
    }

    if let Some(ref tx) = session_event_tx {
        let _ = tx.send(DeviceSessionEvent::DeviceDisconnected {
            device_id: device_id.clone(),
        });
    }

    log::info!("Session ended for device '{}' ({})", display_name, device_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_happy_path_transitions() {
        let mut manager = ConnectionManager::new();
        assert_eq!(manager.state(), ConnectionState::Disconnected);

        assert_eq!(
            manager.transition(ConnectionEvent::DeviceDetected).unwrap(),
            ConnectionState::DeviceFound
        );
        assert_eq!(
            manager.transition(ConnectionEvent::AdbAuthorized).unwrap(),
            ConnectionState::AdbReady
        );
        assert_eq!(
            manager.transition(ConnectionEvent::ForwardEstablished).unwrap(),
            ConnectionState::ForwardReady
        );
        assert_eq!(
            manager.transition(ConnectionEvent::TcpClientConnected).unwrap(),
            ConnectionState::TcpConnected
        );
        assert_eq!(
            manager.transition(ConnectionEvent::AuthSuccess).unwrap(),
            ConnectionState::Authenticated
        );
        assert_eq!(
            manager.transition(ConnectionEvent::EnterIdle).unwrap(),
            ConnectionState::Idle
        );
        assert_eq!(
            manager.transition(ConnectionEvent::StartImageReceived).unwrap(),
            ConnectionState::ReceivingImage
        );
        assert_eq!(
            manager.transition(ConnectionEvent::TransferFinished).unwrap(),
            ConnectionState::UpdatingClipboard
        );
        assert_eq!(
            manager.transition(ConnectionEvent::ClipboardUpdated).unwrap(),
            ConnectionState::Idle
        );
    }

    #[test]
    fn test_recovery_edges() {
        let mut manager = ConnectionManager::new();
        manager.state = ConnectionState::ForwardReady;
        assert_eq!(
            manager.transition(ConnectionEvent::AdbServerDeath).unwrap(),
            ConnectionState::AdbReady
        );

        manager.state = ConnectionState::Idle;
        assert_eq!(
            manager.transition(ConnectionEvent::TcpTimeout).unwrap(),
            ConnectionState::ForwardReady
        );

        manager.state = ConnectionState::TcpConnected;
        assert_eq!(
            manager.transition(ConnectionEvent::AuthFailure).unwrap(),
            ConnectionState::Disconnected
        );

        manager.state = ConnectionState::UpdatingClipboard;
        assert_eq!(
            manager.transition(ConnectionEvent::ClipboardBusy).unwrap(),
            ConnectionState::Idle
        );

        manager.state = ConnectionState::ReceivingImage;
        assert_eq!(
            manager.transition(ConnectionEvent::StreamCancelled).unwrap(),
            ConnectionState::Idle
        );
    }
}
