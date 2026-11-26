const tauri = window.__TAURI__;
const invoke = (cmd, args) => tauri.core.invoke(cmd, args);
const listen = (event, handler) => tauri.event.listen(event, handler);

const els = {
  platformCaption: document.getElementById('platform-caption'),
  trayName: document.getElementById('tray-name'),
  statusPill: document.getElementById('status-pill'),
  btnHide: document.getElementById('btn-hide'),
  btnQuit: document.getElementById('btn-quit'),
  errorBanner: document.getElementById('error-banner'),
  toastBanner: document.getElementById('toast-banner'),
  qrFrame: document.getElementById('qr-frame'),
  btnCopyUri: document.getElementById('btn-copy-uri'),
  btnMintCode: document.getElementById('btn-mint-code'),
  btnStart: document.getElementById('btn-start'),
  btnStop: document.getElementById('btn-stop'),
  btnRestart: document.getElementById('btn-restart'),
  kvUrl: document.getElementById('kv-url'),
  kvCode: document.getElementById('kv-code'),
  kvAdapter: document.getElementById('kv-adapter'),
  kvClients: document.getElementById('kv-clients'),
  kvConfigPath: document.getElementById('kv-config-path'),
  configForm: document.getElementById('config-form'),
  cfgHost: document.getElementById('cfg-host'),
  cfgPort: document.getElementById('cfg-port'),
  cfgName: document.getElementById('cfg-name'),
  cfgAdapter: document.getElementById('cfg-adapter'),
  cfgTlsCert: document.getElementById('cfg-tls-cert'),
  cfgTlsKey: document.getElementById('cfg-tls-key'),
  cfgAutostart: document.getElementById('cfg-autostart'),
  cfgMinimized: document.getElementById('cfg-minimized'),
  cfgSkipPerms: document.getElementById('cfg-skip-perms'),
  workspaceList: document.getElementById('workspace-list'),
  btnAddWorkspace: document.getElementById('btn-add-workspace'),
  btnPickCert: document.getElementById('btn-pick-cert'),
  btnPickKey: document.getElementById('btn-pick-key'),
  btnOpenConfigDir: document.getElementById('btn-open-config-dir'),
  logList: document.getElementById('log-list'),
  btnClearLogs: document.getElementById('btn-clear-logs'),
};

let draftWorkspaces = [];
let configHydrated = false;
let toastTimer = null;

function showToast(msg) {
  els.toastBanner.textContent = msg;
  els.toastBanner.classList.remove('hidden');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => els.toastBanner.classList.add('hidden'), 2600);
}

function renderWorkspaceList() {
  els.workspaceList.textContent = '';
  if (draftWorkspaces.length === 0) {
    const li = document.createElement('li');
    li.className = 'muted';
    li.textContent = 'No workspaces added yet. Click "+ Add Folder".';
    els.workspaceList.appendChild(li);
    return;
  }
  for (const ws of draftWorkspaces) {
    const li = document.createElement('li');
    const span = document.createElement('span');
    span.className = 'mono truncate';
    span.textContent = ws;
    span.title = ws;

    const rm = document.createElement('button');
    rm.type = 'button';
    rm.className = 'btn danger-ghost small';
    rm.textContent = 'Remove';
    rm.addEventListener('click', () => {
      draftWorkspaces = draftWorkspaces.filter((item) => item !== ws);
      renderWorkspaceList();
    });

    li.appendChild(span);
    li.appendChild(rm);
    els.workspaceList.appendChild(li);
  }
}

function hydrateConfigForm(cfg) {
  if (!cfg) return;
  els.cfgHost.value = cfg.host || '0.0.0.0';
  els.cfgPort.value = String(cfg.port ?? 8787);
  els.cfgName.value = cfg.hostName || '';
  els.cfgAdapter.value = cfg.adapter || 'auto';
  els.cfgTlsCert.value = cfg.tlsCertPath || '';
  els.cfgTlsKey.value = cfg.tlsKeyPath || '';
  els.cfgAutostart.checked = Boolean(cfg.autoStartBridge);
  els.cfgMinimized.checked = Boolean(cfg.startMinimized);
  els.cfgSkipPerms.checked = Boolean(cfg.allowSkipPermissions);
  draftWorkspaces = Array.isArray(cfg.workspaces) ? [...cfg.workspaces] : [];
  renderWorkspaceList();
  configHydrated = true;
}

function renderLogs(logs) {
  els.logList.textContent = '';
  if (!logs || logs.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'muted';
    empty.textContent = 'No activity logged yet.';
    els.logList.appendChild(empty);
    return;
  }
  for (const item of logs) {
    const row = document.createElement('div');
    row.className = 'log-item';

    const time = document.createElement('span');
    time.className = 'log-time';
    time.textContent = new Date(item.time).toLocaleTimeString();

    const msg = document.createElement('span');
    if (item.level === 'error') msg.className = 'log-err';
    msg.textContent = item.message;

    row.appendChild(time);
    row.appendChild(msg);
    els.logList.appendChild(row);
  }
}

function renderState(state) {
  if (!state) return;

  els.platformCaption.textContent = `Rust v${state.version} · ${state.platform}-${state.arch}`;
  els.trayName.textContent = state.trayLabel || 'Taskbar Tray';
  els.btnHide.textContent = `Hide to ${state.trayLabel || 'Tray'}`;

  if (state.running) {
    els.statusPill.textContent = 'Running';
    els.statusPill.className = 'status-pill running';
  } else {
    els.statusPill.textContent = 'Stopped';
    els.statusPill.className = 'status-pill stopped';
  }

  els.btnStart.disabled = state.running;
  els.btnStop.disabled = !state.running;
  els.btnRestart.disabled = !state.running;
  els.btnCopyUri.disabled = !state.running || !state.info?.pairingUri;
  els.btnMintCode.disabled = !state.running;

  if (state.error) {
    els.errorBanner.textContent = state.error;
    els.errorBanner.classList.remove('hidden');
  } else {
    els.errorBanner.classList.add('hidden');
  }

  els.qrFrame.textContent = '';
  if (state.running && state.qrSvg) {
    const img = document.createElement('img');
    img.className = 'qr-img';
    img.alt = 'AntiRemote Pairing QR Code';
    img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(state.qrSvg)}`;
    els.qrFrame.appendChild(img);
  } else {
    const empty = document.createElement('div');
    empty.className = 'qr-empty';
    empty.textContent = 'Start bridge to generate QR code';
    els.qrFrame.appendChild(empty);
  }

  els.kvUrl.textContent = state.info?.baseUrl || '—';
  els.kvCode.textContent = state.info?.pairingCode || '—';
  els.kvAdapter.textContent = state.info
    ? `${state.info.adapterMode} (agy: ${state.info.agyInstalled ? 'installed' : 'not found'})`
    : '—';
  els.kvClients.textContent = String(state.clientsCount ?? 0);
  els.kvConfigPath.textContent = state.configPath || '—';
  els.kvConfigPath.title = state.configPath || '';

  if (!configHydrated && state.config) {
    hydrateConfigForm(state.config);
  }
  renderLogs(state.logs);
}

for (const tabBtn of document.querySelectorAll('.tab')) {
  tabBtn.addEventListener('click', () => {
    const target = tabBtn.dataset.tab;
    for (const b of document.querySelectorAll('.tab')) {
      const isSelected = b.dataset.tab === target;
      b.classList.toggle('active', isSelected);
      b.setAttribute('aria-selected', String(isSelected));
    }
    for (const panel of document.querySelectorAll('.panel')) {
      const active = panel.id === `panel-${target}`;
      panel.classList.toggle('active', active);
      panel.hidden = !active;
    }
  });
}

els.btnHide.addEventListener('click', () => { void invoke('hide_window_to_tray'); });
els.btnQuit.addEventListener('click', () => { void invoke('quit_app'); });
els.btnStart.addEventListener('click', async () => renderState(await invoke('start_bridge')));
els.btnStop.addEventListener('click', async () => renderState(await invoke('stop_bridge')));
els.btnRestart.addEventListener('click', async () => renderState(await invoke('restart_bridge')));
els.btnMintCode.addEventListener('click', async () => {
  renderState(await invoke('mint_pairing'));
  showToast('Generated fresh 10-minute one-time pairing code.');
});
els.btnCopyUri.addEventListener('click', async () => {
  if (await invoke('copy_pairing_uri')) {
    showToast('Pairing URI copied to clipboard.');
  }
});

els.btnAddWorkspace.addEventListener('click', async () => {
  const dir = await invoke('pick_workspace_dir');
  if (dir && !draftWorkspaces.includes(dir)) {
    draftWorkspaces.push(dir);
    renderWorkspaceList();
  }
});

els.btnPickCert.addEventListener('click', async () => {
  const file = await invoke('pick_tls_file', { kind: 'cert' });
  if (file) els.cfgTlsCert.value = file;
});

els.btnPickKey.addEventListener('click', async () => {
  const file = await invoke('pick_tls_file', { kind: 'key' });
  if (file) els.cfgTlsKey.value = file;
});

els.btnOpenConfigDir.addEventListener('click', () => { void invoke('open_config_dir'); });
els.btnClearLogs.addEventListener('click', async () => renderState(await invoke('clear_logs')));

els.configForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const payload = {
    host: els.cfgHost.value.trim(),
    port: Number(els.cfgPort.value),
    hostName: els.cfgName.value.trim(),
    adapter: els.cfgAdapter.value,
    workspaces: draftWorkspaces,
    tlsCertPath: els.cfgTlsCert.value.trim(),
    tlsKeyPath: els.cfgTlsKey.value.trim(),
    autoStartBridge: els.cfgAutostart.checked,
    startMinimized: els.cfgMinimized.checked,
    launchAtLogin: false,
    allowSkipPermissions: els.cfgSkipPerms.checked,
  };
  try {
    const updated = await invoke('save_config', { config: payload });
    hydrateConfigForm(updated.config);
    renderState(updated);
    showToast('Configuration saved.');
  } catch (err) {
    els.errorBanner.textContent = String(err);
    els.errorBanner.classList.remove('hidden');
  }
});

listen('bridge:state', (ev) => renderState(ev.payload));
invoke('get_state').then(renderState);
