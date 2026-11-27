use crate::clipboard::ClipboardService;
use crate::ui::{ImageDimensions, UiEvent};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Instant;

/// Service responsible for gathering image chunks and handing them to the clipboard.
pub struct ImageTransferService {
    clipboard_service: Arc<ClipboardService>,
    active_image_id: Option<u32>,
    active_global_seq: u64,
    transfer_start_time: Option<Instant>,
    buffer: Vec<u8>,
    is_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ui_event_tx: Option<Sender<UiEvent>>,
    device_name: String,
}

impl ImageTransferService {
    /// Creates a new `ImageTransferService`.
    pub fn new(
        clipboard_service: Arc<ClipboardService>,
        is_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
        ui_event_tx: Option<Sender<UiEvent>>,
        device_name: String,
    ) -> Self {
        Self {
            clipboard_service,
            active_image_id: None,
            active_global_seq: 0,
            transfer_start_time: None,
            buffer: Vec::new(),
            is_active,
            ui_event_tx,
            device_name,
        }
    }

    /// Handles a START_IMAGE notification with the global sequence ID.
    pub fn start_image(&mut self, image_id: u32, expected_size: u64, global_seq: u64) {
        log::info!(
            "ImageTransfer: Start receiving ImageID={}, expected size={} bytes (global_seq={})",
            image_id,
            expected_size,
            global_seq
        );
        self.active_image_id = Some(image_id);
        self.active_global_seq = global_seq;
        self.transfer_start_time = Some(Instant::now());
        self.buffer.clear();
        if expected_size > 0 {
            self.buffer.reserve(expected_size as usize);
        }
    }

    /// Appends incoming CHUNK data if it matches the current in-flight transfer.
    pub fn append_chunk(&mut self, image_id: u32, chunk_data: &[u8]) {
        if self.active_image_id == Some(image_id) {
            self.buffer.extend_from_slice(chunk_data);
        } else {
            log::warn!("Discarding chunk for ImageID={} (active: {:?})", image_id, self.active_image_id);
        }
    }

    /// Discards any partial buffer and cancels the active transfer.
    pub fn cancel_transfer(&mut self, image_id: u32) {
        if self.active_image_id == Some(image_id) {
            log::info!("ImageTransfer: Cancelled transfer for ImageID={}", image_id);
            self.active_image_id = None;
            self.active_global_seq = 0;
            self.transfer_start_time = None;
            self.buffer.clear();
            self.buffer.shrink_to_fit();
        }
    }

    /// Finalizes the image transfer and submits the buffer to the ClipboardService.
    pub fn finalize_image(&mut self, image_id: u32) {
        if self.active_image_id == Some(image_id) {
            let global_seq = self.active_global_seq;
            let latency_ms = self
                .transfer_start_time
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(0);

            log::info!(
                "ImageTransfer: Completed receiver of ImageID={}, total size={} bytes (seq: {}, latency: {}ms)",
                image_id,
                self.buffer.len(),
                global_seq,
                latency_ms
            );
            let completed_image = std::mem::take(&mut self.buffer);

            // If the service is paused (Off), discard the incoming image and return
            if !self.is_active.load(std::sync::atomic::Ordering::Relaxed) {
                log::info!("SnapPaste is Paused (Off). Discarding screenshot transfer.");
                self.active_image_id = None;
                self.active_global_seq = 0;
                self.transfer_start_time = None;
                return;
            }

            // Hand off to the clipboard first: backup + UI below run concurrently with it.
            self.clipboard_service.copy_png(completed_image.clone(), global_seq);

            // Save a physical copy to the PC's Pictures/SnapPaste directory
            if let Ok(profile_dir) = std::env::var("USERPROFILE") {
                let mut path = std::path::PathBuf::from(profile_dir);
                path.push("Pictures");
                path.push("SnapPaste");
                if let Err(e) = std::fs::create_dir_all(&path) {
                    log::error!("Failed to create local SnapPaste Pictures directory: {}", e);
                } else {
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis();
                    path.push(format!("screenshot_{}.png", ts));
                    if let Err(e) = std::fs::write(&path, &completed_image) {
                        log::error!("Failed to write screenshot file copy to disk: {}", e);
                    } else {
                        log::info!("Successfully saved image backup to: {:?}", path);
                    }
                }
            }

            // Send telemetry event to UI
            if let Some(ref tx) = self.ui_event_tx {
                use base64::Engine;
                let b64 = base64::engine::general_purpose::STANDARD.encode(&completed_image);
                let image_src = format!("data:image/png;base64,{}", b64);
                let size_bytes = completed_image.len();
                let size_formatted = if size_bytes < 1024 * 1024 {
                    format!("{:.1} KB", size_bytes as f64 / 1024.0)
                } else {
                    format!("{:.2} MB", size_bytes as f64 / (1024.0 * 1024.0))
                };

                let dimensions = png_dimensions(&completed_image);

                let _ = tx.send(UiEvent::ScreenshotReceived {
                    device_name: self.device_name.clone(),
                    latency_ms,
                    image_src,
                    size_bytes,
                    size_formatted,
                    dimensions,
                });
            }

            self.active_image_id = None;
            self.active_global_seq = 0;
            self.transfer_start_time = None;
        } else {
            log::warn!("Discarding END_IMAGE for ImageID={} (active: {:?})", image_id, self.active_image_id);
        }
    }

    /// Resets the internal state on connection drops.
    pub fn reset(&mut self) {
        self.active_image_id = None;
        self.active_global_seq = 0;
        self.transfer_start_time = None;
        self.buffer.clear();
        self.buffer.shrink_to_fit();
    }
}

/// Reads width/height from the PNG IHDR header (bytes 16..24, big-endian) without decoding.
fn png_dimensions(bytes: &[u8]) -> ImageDimensions {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageDimensions {
            width: u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
            height: u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
        }
    } else {
        ImageDimensions { width: 0, height: 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::png_dimensions;

    #[test]
    fn png_dimensions_reads_ihdr() {
        let mut buf = Vec::new();
        image::RgbaImage::new(1080, 2400)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        let d = png_dimensions(&buf);
        assert_eq!((d.width, d.height), (1080, 2400));
        assert_eq!(png_dimensions(b"not a png").width, 0);
    }
}
