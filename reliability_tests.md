# SnapPaste — End-to-End Reliability & Multi-Device Verification Guide

This document describes how to execute reliability tests and verify fault-tolerant recovery and multi-device behaviors across the SnapPaste connection, transmission, and clipboard layers.

---

## 1. Multi-Device Concurrent Pairing & Streaming Verification

### Test 1.1: Concurrent 2-Device Pairing (TOFU)
1. Launch the Desktop application (`snappaste-desktop.exe`).
2. Connect **Device A** (e.g. Pixel 8) via USB.
   - Observe tray icon updates to `● SnapPaste: 1 device connected`.
   - Inspect `devices.json`: verify Device A is stored with its `device_id`, `display_name`, `pairing_token`, and `adb_serial`.
3. Connect **Device B** (e.g. Galaxy S23) via USB.
   - Observe tray icon updates to `● SnapPaste: 2 devices connected`.
   - Inspect `devices.json`: verify both devices are registered.
4. Take a screenshot on Device A → verify immediate paste on PC with **`Ctrl + V`**.
5. Take a screenshot on Device B → verify immediate paste on PC with **`Ctrl + V`**.

---

### Test 1.2: Cross-Device Stream Disconnect Isolation
1. With both Device A and Device B connected in `Idle` state:
2. Start streaming a large screenshot from Device A.
3. While Device A is transmitting chunks, **unplug Device B's USB cable**.
4. **Expected Result:**
   - Device A's transmission completes successfully without interruption.
   - Device A's screenshot is committed to the Windows clipboard.
   - Device B transitions cleanly to `Disconnected` and its session worker terminates without panics or memory leaks.
   - Desktop tray updates to `● SnapPaste: 1 device connected`.

---

### Test 1.3: Duplicate Session / Rapid Replug Teardown
1. Connect Device A via USB.
2. Rapidly unplug and replug Device A within 500ms.
3. **Expected Result:**
   - The desktop detects the new `HELLO` + `AUTH` with the same `device_id`.
   - The older session's TCP socket and worker loop are torn down immediately.
   - The new session is accepted cleanly without duplicate session conflicts or stale state.
   - Screenshots taken immediately after replug stream and paste properly.

---

### Test 1.4: Per-Device Pause / Resume Toggle
1. Open the System Tray menu → navigate to **Paired Devices**.
2. Uncheck **Device Enabled** for Device A (Device B remains enabled).
3. Take a screenshot on Device A:
   - **Expected Result:** Screenshot streams over wire but is discarded by Desktop (`SnapPaste is Paused (Off)`). Clipboard is NOT updated.
4. Take a screenshot on Device B:
   - **Expected Result:** Screenshot is processed and immediately written to clipboard.
5. Re-check **Device Enabled** for Device A:
   - Take a screenshot on Device A → immediately updates clipboard.

---

### Test 1.5: Forget Device & ADB Reverse Cleanup
1. In the System Tray menu → **Paired Devices** → Device A → click **Forget Device**.
2. **Expected Result:**
   - Device A is removed from `devices.json`.
   - Desktop calls `adb -s <serial_A> reverse --remove tcp:9999`.
   - Active session for Device A is cleanly terminated.
   - Run `adb -s <serial_A> reverse --list` in terminal: verify no active reverse rules remain for port 9999 on Device A.
3. Re-plug Device A via USB:
   - Device A connects and automatically re-pairs via TOFU, creating a fresh entry in `devices.json`.

---

## 2. Rapid-Fire Screenshot Test (Queue-of-1 & Cancel Verification)

Validates that when bursts of screenshots occur on a phone, older in-flight transfers are cancelled immediately, resources are freed, and only the latest screenshot is written to the Windows clipboard.

### Automated Simulation via ADB
```bash
# Execute in bash to simulate 5 screenshots arriving within 500ms on a specific device
for i in {1..5}; do
  adb -s <SERIAL> shell content insert --uri content://media/external/images/media \
    --bind name:s:"Screenshot_rapid_$i.png" \
    --bind mime_type:s:"image/png" \
    --bind relative_path:s:"Pictures/Screenshots" \
    --bind is_pending:i:0
  sleep 0.1
done
```

### Expected Log Output (`app.log`)
```text
[INFO] [connection:380] Device 550e84...: NEW_SCREENSHOT (ImageID=1)
[INFO] [transfer:31] ImageTransfer: Start receiving ImageID=1, expected size=854932 bytes (global_seq=101)
[INFO] [transfer:50] ImageTransfer: Cancelled transfer for ImageID=1
[INFO] [connection:380] Device 550e84...: NEW_SCREENSHOT (ImageID=2)
[INFO] [transfer:31] ImageTransfer: Start receiving ImageID=2, expected size=854932 bytes (global_seq=102)
...
[INFO] [transfer:60] ImageTransfer: Completed receiver of ImageID=5, total size=854932 bytes (seq: 105)
[INFO] [clipboard:77] [Performance] Clipboard updated successfully in 11 ms (Size: 854932 bytes, seq: 105).
```

---

## 3. State Machine Recovery Edges Verification

### A. ADB Server Crash Recovery
1. While devices are connected in `Idle` state, kill the local ADB server on your PC:
   ```bash
   adb kill-server
   ```
2. **Expected result:**
   - Event-driven device tracker detects ADB server termination.
   - Desktop resets port forwards, logs the disconnects, and automatically re-establishes `adb track-devices` and port reversals as soon as ADB restarts.

### B. TCP Heartbeat & Keep-Alive Timeout
1. Disable ADB networking or disconnect device abruptly.
2. The Desktop sends a `PING` every 5 seconds.
3. If no `PONG` response is received within 12 seconds:
   - Heartbeat timeout triggers and closes the connection.
   - Android client enters its retry loop and automatically reconnects once network/USB path is restored.

### C. Clipboard Lock & Busy Recovery
1. Open another program on Windows that locks the clipboard.
2. Send a screenshot from any paired Android phone.
3. **Expected result:**
   - `ClipboardService` logs `Clipboard copy failed: Failed to OpenClipboard.`
   - Application does **not** crash. Image is safely dropped and connection returns to `Idle`.

---

## 4. Performance Budget Scorecard

Verify these log metrics in `app.log`:
- **Cold Startup Time:** Target `<300ms` (Logged as `[Performance] Cold startup completed in X ms`).
- **Clipboard Update Time:** Target `<20ms` (Logged as `[Performance] Clipboard updated successfully in X ms`).
- **Idle RAM footprint:** `<15MB` across multiple connected devices.
