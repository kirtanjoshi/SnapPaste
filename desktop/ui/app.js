// SnapPaste Desktop Dashboard Frontend Controller
(function () {
  // State
  const state = {
    devices: [],
    activeDeviceIds: new Set(),
    isGlobalSyncActive: true,
    autoStart: false,
    capturesCount: 0,
    latencies: [],
    history: []
  };

  // DOM Elements
  const masterSyncToggle = document.getElementById('masterSyncToggle');
  const globalSyncStatus = document.getElementById('globalSyncStatus');
  const globalSyncText = document.getElementById('globalSyncText');
  const btnMinimize = document.getElementById('btnMinimize');
  const btnClose = document.getElementById('btnClose');
  const devicesList = document.getElementById('devicesList');
  const devicesEmptyState = document.getElementById('devicesEmptyState');
  const deviceCountBadge = document.getElementById('deviceCountBadge');
  const totalCapturesCount = document.getElementById('totalCapturesCount');
  const avgLatencyStat = document.getElementById('avgLatencyStat');

  const previewPlaceholder = document.getElementById('previewPlaceholder');
  const previewContainer = document.getElementById('previewContainer');
  const previewImg = document.getElementById('previewImg');
  const copiedBadge = document.getElementById('copiedBadge');
  const historyStrip = document.getElementById('historyStrip');

  const telDevice = document.getElementById('telDevice');
  const telLatency = document.getElementById('telLatency');
  const telResolution = document.getElementById('telResolution');
  const telFormat = document.getElementById('telFormat');
  const telSize = document.getElementById('telSize');

  const btnOpenBackupDir = document.getElementById('btnOpenBackupDir');
  const btnToggleLogs = document.getElementById('btnToggleLogs');
  const autoStartToggle = document.getElementById('autoStartToggle');
  const btnExitApp = document.getElementById('btnExitApp');

  const logsDrawer = document.getElementById('logsDrawer');
  const logsTerminal = document.getElementById('logsTerminal');
  const btnCloseLogs = document.getElementById('btnCloseLogs');
  const btnClearLogs = document.getElementById('btnClearLogs');
  const btnOpenNotepad = document.getElementById('btnOpenNotepad');

  const btnRefreshDevices = document.getElementById('btnRefreshDevices');

  // IPC Dispatch Helper
  function sendIpc(type, payload = {}) {
    const msg = JSON.stringify({ type, ...payload });
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      window.ipc.postMessage(msg);
    } else if (window.chrome && window.chrome.webview) {
      window.chrome.webview.postMessage(msg);
    } else {
      console.log('[IPC Mock Send]:', msg);
    }
  }

  // Window Controls
  btnMinimize.addEventListener('click', () => sendIpc('minimize_window'));
  btnClose.addEventListener('click', () => sendIpc('hide_window'));
  btnExitApp.addEventListener('click', () => {
    if (confirm('Exit SnapPaste entirely? Background screenshot streaming will stop.')) {
      sendIpc('exit_app');
    }
  });

  // Toggles
  masterSyncToggle.addEventListener('change', (e) => {
    state.isGlobalSyncActive = e.target.checked;
    updateGlobalSyncUI();
    sendIpc('toggle_active', { active: state.isGlobalSyncActive });
  });

  autoStartToggle.addEventListener('change', (e) => {
    state.autoStart = e.target.checked;
    sendIpc('toggle_autostart', { enabled: state.autoStart });
  });

  btnOpenBackupDir.addEventListener('click', () => sendIpc('open_backup_dir'));
  btnOpenNotepad.addEventListener('click', () => sendIpc('open_log_file'));

  if (btnRefreshDevices) {
    btnRefreshDevices.addEventListener('click', () => {
      btnRefreshDevices.classList.add('spinning');
      sendIpc('refresh_devices');
      setTimeout(() => {
        btnRefreshDevices.classList.remove('spinning');
      }, 1000);
    });
  }

  // Logs Drawer
  btnToggleLogs.addEventListener('click', () => {
    logsDrawer.classList.toggle('hidden');
    if (!logsDrawer.classList.contains('hidden')) {
      logsTerminal.scrollTop = logsTerminal.scrollHeight;
    }
  });

  btnCloseLogs.addEventListener('click', () => logsDrawer.classList.add('hidden'));
  btnClearLogs.addEventListener('click', () => {
    logsTerminal.innerHTML = '<div class="log-line info">[LOGS CLEARED]</div>';
  });

  function appendLog(level, message) {
    const line = document.createElement('div');
    line.className = `log-line ${level || 'info'}`;
    const now = new Date().toLocaleTimeString();
    line.textContent = `[${now}] ${message}`;
    logsTerminal.appendChild(line);
    if (!logsDrawer.classList.contains('hidden')) {
      logsTerminal.scrollTop = logsTerminal.scrollHeight;
    }
  }

  function updateGlobalSyncUI() {
    masterSyncToggle.checked = state.isGlobalSyncActive;
    if (state.isGlobalSyncActive) {
      globalSyncStatus.className = 'global-sync-badge active';
      globalSyncText.textContent = 'Sync Active';
    } else {
      globalSyncStatus.className = 'global-sync-badge paused';
      globalSyncText.textContent = 'Sync Paused';
    }
  }

  function renderDevices() {
    const activeCount = state.activeDeviceIds.size;
    deviceCountBadge.textContent = `${activeCount} Connected`;

    if (state.devices.length === 0) {
      devicesEmptyState.style.display = 'flex';
      return;
    }

    devicesEmptyState.style.display = 'none';
    
    // Clear dynamic cards
    const existingCards = devicesList.querySelectorAll('.device-card');
    existingCards.forEach(c => c.remove());

    state.devices.forEach(dev => {
      const isOnline = state.activeDeviceIds.has(dev.device_id);
      const isPaused = !!dev.is_paused;

      const card = document.createElement('div');
      card.className = `device-card ${isOnline ? 'connected' : 'disconnected'}`;
      card.id = `dev-${dev.device_id}`;

      card.innerHTML = `
        <div class="device-top">
          <div class="device-info">
            <div class="device-icon-box">
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
                <rect x="5" y="2" width="14" height="20" rx="2" ry="2"></rect>
                <line x1="12" y1="18" x2="12.01" y2="18"></line>
              </svg>
            </div>
            <div class="device-meta">
              <h4>${escapeHtml(dev.device_name || 'Android Device')}</h4>
              <div class="device-status-text ${isOnline ? 'online' : ''}">
                <span class="pulse-dot" style="width: 5px; height: 5px;"></span>
                <span>${isOnline ? (isPaused ? 'Online (Paused)' : 'Active • USB') : 'Disconnected'}</span>
              </div>
            </div>
          </div>
        </div>
        <div class="device-actions">
          <label class="toggle-switch-wrapper inline" title="Pause sync for this device">
            <span class="toggle-label-sub" style="font-size: 11px;">Sync</span>
            <div class="toggle-switch small">
              <input type="checkbox" class="dev-sync-chk" data-id="${dev.device_id}" ${!isPaused ? 'checked' : ''}>
              <span class="slider"></span>
            </div>
          </label>
          <button class="action-btn-small danger dev-forget-btn" data-id="${dev.device_id}">Forget</button>
        </div>
      `;

      // Event listeners for card buttons
      const chk = card.querySelector('.dev-sync-chk');
      chk.addEventListener('change', (e) => {
        const id = e.target.getAttribute('data-id');
        sendIpc('toggle_device_paused', { device_id: id });
      });

      const forgetBtn = card.querySelector('.dev-forget-btn');
      forgetBtn.addEventListener('click', (e) => {
        const id = e.target.getAttribute('data-id');
        if (confirm(`Unpair and forget '${dev.device_name}'?`)) {
          sendIpc('forget_device', { device_id: id });
        }
      });

      devicesList.appendChild(card);
    });
  }

  function handleScreenshotReceived(data) {
    state.capturesCount++;
    totalCapturesCount.textContent = state.capturesCount;

    if (data.latency_ms) {
      state.latencies.push(data.latency_ms);
      if (state.latencies.length > 20) state.latencies.shift();
      const avg = Math.round(state.latencies.reduce((a, b) => a + b, 0) / state.latencies.length);
      avgLatencyStat.textContent = `${avg}ms`;
    }

    // Telemetry updates
    telDevice.textContent = data.device_name || 'Phone';
    telLatency.textContent = data.latency_ms ? `${data.latency_ms} ms` : '< 150 ms';
    telResolution.textContent = data.dimensions ? `${data.dimensions.width} × ${data.dimensions.height}` : 'Native';
    telSize.textContent = data.size_formatted || (data.size_bytes ? `${Math.round(data.size_bytes / 1024)} KB` : '—');

    // Display image
    if (data.image_src) {
      previewPlaceholder.classList.add('hidden');
      previewContainer.classList.remove('hidden');
      previewImg.src = data.image_src;

      // Pulse the copied badge toast
      copiedBadge.style.animation = 'none';
      setTimeout(() => {
        copiedBadge.style.animation = 'pop-toast 0.4s cubic-bezier(0.16, 1, 0.3, 1)';
      }, 10);

      // Add to history
      addHistoryItem(data.image_src, data.device_name || 'Phone');
    }

    appendLog('info', `Screenshot received from ${data.device_name || 'Device'} (${data.latency_ms || 0}ms) -> Copied to Windows Clipboard`);
  }

  function addHistoryItem(src, title) {
    state.history.unshift({ src, title });
    if (state.history.length > 8) state.history.pop();

    historyStrip.innerHTML = '';
    state.history.forEach((item) => {
      const thumb = document.createElement('div');
      thumb.className = 'history-thumb';
      thumb.title = `Click to view & re-copy screenshot from ${item.title}`;
      thumb.innerHTML = `<img src="${item.src}" alt="${item.title}">`;
      thumb.addEventListener('click', () => {
        previewImg.src = item.src;
        previewPlaceholder.classList.add('hidden');
        previewContainer.classList.remove('hidden');
        sendIpc('recopy_image', { src: item.src });
      });
      historyStrip.appendChild(thumb);
    });
  }

  function escapeHtml(str) {
    return str.replace(/[&<>'"]/g, 
      tag => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', "'": '&#39;', '"': '&quot;' }[tag] || tag)
    );
  }

  // Global Dispatch Receiver from Rust
  window.onRustEvent = function (event) {
    try {
      const data = (typeof event === 'string') ? JSON.parse(event) : event;
      console.log('[Rust Event]:', data.type, data);

      switch (data.type) {
        case 'init_state':
          state.devices = data.paired_devices || [];
          state.activeDeviceIds = new Set(data.active_device_ids || []);
          state.isGlobalSyncActive = data.is_active !== false;
          state.autoStart = !!data.auto_start;
          autoStartToggle.checked = state.autoStart;
          updateGlobalSyncUI();
          renderDevices();
          break;

        case 'device_connected':
          state.activeDeviceIds.add(data.device_id);
          // If not in devices list, add it
          if (!state.devices.some(d => d.device_id === data.device_id)) {
            state.devices.push({
              device_id: data.device_id,
              device_name: data.device_name || 'Android Device',
              is_paused: false
            });
          }
          renderDevices();
          appendLog('info', `Device connected: ${data.device_name} (${data.device_id})`);
          break;

        case 'device_disconnected':
          state.activeDeviceIds.delete(data.device_id);
          renderDevices();
          appendLog('warn', `Device disconnected: ${data.device_id}`);
          break;

        case 'devices_updated':
          state.devices = data.devices || [];
          state.activeDeviceIds = new Set(data.active_device_ids || []);
          renderDevices();
          break;

        case 'screenshot_received':
          handleScreenshotReceived(data);
          break;

        case 'sync_state_changed':
          state.isGlobalSyncActive = data.active;
          updateGlobalSyncUI();
          break;

        case 'log':
          appendLog(data.level, data.message);
          break;
      }
    } catch (err) {
      console.error('Error handling Rust event:', err);
    }
  };

  // Signal UI is ready to Rust backend
  window.addEventListener('DOMContentLoaded', () => {
    sendIpc('ui_ready');
  });
})();
