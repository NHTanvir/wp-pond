// WP Pond — LocalWP-identical frontend
// Talks to Rust engine via Tauri command bridge.
const invoke = window.__TAURI__.core.invoke;

// ── State ──
let sites = [];
let sel = null;      // selected Site object
let activeTab = 'overview';

// ── Toast ──
const toastEl = document.getElementById('toast');
let toastTimer;
function toast(msg, err) {
  clearTimeout(toastTimer);
  toastEl.textContent = msg;
  toastEl.className = 'show' + (err ? ' err' : '');
  toastTimer = setTimeout(() => (toastEl.className = ''), 2800);
}
function errMsg(e) {
  if (e && e.kind) return e.kind + (e.detail ? ': ' + e.detail : '');
  return typeof e === 'string' ? e : JSON.stringify(e);
}

// ── Tauri bridge ──
async function call(cmd, args) {
  try {
    return await invoke(cmd, args || {});
  } catch (e) {
    toast(errMsg(e), true);
    throw e;
  }
}

// ── Site list ──
function dotClass(status) {
  return { running: 'running', starting: 'starting', error: 'error' }[status] || 'stopped';
}

function renderList() {
  const listEl = document.getElementById('siteList');
  const countEl = document.getElementById('runningCount');
  listEl.innerHTML = '';

  const runCount = sites.filter(s => s.status === 'running').length;
  countEl.textContent = runCount + ' site' + (runCount === 1 ? '' : 's') + ' running';

  if (!sites.length) {
    listEl.innerHTML = '<div style="padding:16px;font-size:12px;color:#9ca3af;text-align:center;">No sites yet</div>';
    return;
  }
  sites.forEach(s => {
    const el = document.createElement('div');
    el.className = 'site-item' + (sel && sel.id === s.id ? ' active' : '');
    el.innerHTML = `<span class="site-dot ${dotClass(s.status)}"></span><span class="site-item-name">${esc(s.name)}</span>`;
    el.addEventListener('click', () => { sel = s; renderList(); renderDetail(); });
    listEl.appendChild(el);
  });
}

// ── Detail view ──
const detailEmpty = document.getElementById('detailEmpty');
const detailView  = document.getElementById('detailView');

function renderDetail() {
  if (!sel) {
    detailEmpty.style.display = '';
    detailView.classList.remove('visible');
    return;
  }
  detailEmpty.style.display = 'none';
  detailView.classList.add('visible');

  const s = sel;
  const running = s.status === 'running';
  const starting = s.status === 'starting';

  document.getElementById('dvName').textContent = s.name;
  document.getElementById('dvStatus').textContent =
    running ? '● Running' : starting ? '◌ Starting…' : '';

  const toggleBtn   = document.getElementById('toggleBtn');
  const toggleLabel = document.getElementById('toggleLabel');
  const toggleIcon  = document.getElementById('toggleIcon');
  if (running) {
    toggleBtn.className = 'dv-toggle-btn stop';
    toggleLabel.textContent = 'Stop site';
    toggleIcon.innerHTML = '<rect x="6" y="4" width="4" height="16" fill="currentColor"/><rect x="14" y="4" width="4" height="16" fill="currentColor"/>';
  } else {
    toggleBtn.className = 'dv-toggle-btn';
    toggleLabel.textContent = starting ? 'Starting…' : 'Start site';
    toggleIcon.innerHTML = '<polygon points="5,3 19,12 5,21" fill="currentColor" stroke="none"/>';
  }
  toggleBtn.disabled = starting;

  // Overview
  document.getElementById('ov-domain').textContent = s.domain;
  document.getElementById('ov-ssl').textContent = s.domain + '.crt';
  document.getElementById('ov-webserver').textContent = s.webServer || 'nginx';
  document.getElementById('ov-php').textContent = s.phpVersion;
  document.getElementById('ov-db').textContent = 'MariaDB ' + (s.dbVersion || '11.8.8');
  document.getElementById('ov-wp').textContent = s.wpVersion || '—';
  const xdOn = !!s.xdebugEnabled;
  document.getElementById('ov-xdebug').checked = xdOn;
  document.getElementById('tools-xdebug').checked = xdOn;

  // Database tab
  document.getElementById('db-name').textContent = s.name;
  document.getElementById('db-ver').textContent = 'MariaDB ' + (s.dbVersion || '11.8.8');
}

// ── Tab switching ──
document.querySelectorAll('.dv-tab').forEach(btn => {
  btn.addEventListener('click', () => {
    activeTab = btn.dataset.tab;
    document.querySelectorAll('.dv-tab').forEach(b => b.classList.remove('active'));
    btn.classList.add('active');
    document.querySelectorAll('.tab-pane').forEach(p => p.classList.remove('active'));
    document.getElementById('tab-' + activeTab).classList.add('active');
  });
});

// ── Start / Stop ──
document.getElementById('toggleBtn').addEventListener('click', async () => {
  if (!sel) return;
  const wasRunning = sel.status === 'running';
  try {
    const updated = await call(wasRunning ? 'stop_site' : 'start_site', { id: sel.id });
    patchSite(updated);
    toast(wasRunning ? 'Site stopped' : 'Site started');
  } catch (_) {}
});

// ── Open site / WP Admin ──
document.getElementById('openSiteBtn').addEventListener('click', async () => {
  if (!sel) return;
  await call('open_url', { url: sel.url }).catch(() => {});
});
document.getElementById('wpAdminBtn').addEventListener('click', async () => {
  if (!sel) return;
  await call('open_url', { url: sel.adminUrl }).catch(() => {});
});

// ── Site folder / shell ──
document.getElementById('folderBtn').addEventListener('click', async () => {
  if (!sel) return;
  await call('open_folder', { id: sel.id }).catch(() => {});
});
document.getElementById('shellBtn').addEventListener('click', async () => {
  if (!sel) return;
  await call('open_shell', { id: sel.id }).catch(() => {});
});

// ── Xdebug toggles ──
function syncXdebug(value) {
  document.getElementById('ov-xdebug').checked = value;
  document.getElementById('tools-xdebug').checked = value;
}

async function applyXdebug(on) {
  if (!sel) return;
  const prev = !!sel.xdebugEnabled;
  syncXdebug(on);
  try {
    await call('set_xdebug', { id: sel.id, on });
    sel.xdebugEnabled = on;
    toast('Xdebug ' + (on ? 'enabled' : 'disabled'));
  } catch (_) {
    syncXdebug(prev);
  }
}

document.getElementById('ov-xdebug').addEventListener('change', e => applyXdebug(e.target.checked));
document.getElementById('tools-xdebug').addEventListener('change', e => applyXdebug(e.target.checked));

// ── Mailpit / Adminer ──
document.getElementById('mailpitBtn').addEventListener('click', async () => {
  try {
    await call('start_mailpit', {});
    await call('open_url', { url: 'http://localhost:8025' });
  } catch (_) {}
});
document.getElementById('adminerBtn').addEventListener('click', async () => {
  if (!sel) return;
  try {
    const url = await call('enable_adminer', { siteId: sel.id });
    await call('open_url', { url });
  } catch (_) {}
});

// ── Context menu (more "•••") ──
const ctxMenu = document.getElementById('ctxMenu');

document.getElementById('moreBtn').addEventListener('click', e => {
  e.stopPropagation();
  const r = e.currentTarget.getBoundingClientRect();
  ctxMenu.style.top  = (r.bottom + 4) + 'px';
  ctxMenu.style.left = r.left + 'px';
  ctxMenu.classList.add('open');
});
document.addEventListener('click', () => ctxMenu.classList.remove('open'));

document.getElementById('ctxClone').addEventListener('click', async () => {
  if (!sel) return;
  const newName = prompt('Clone "' + sel.name + '" as (new site name):');
  if (!newName || !newName.trim()) return;
  try {
    const cloned = await call('clone_site', { id: sel.id, newName: newName.trim() });
    sites.push(cloned);
    sel = cloned;
    renderList();
    renderDetail();
    toast('Site cloned: ' + cloned.name);
  } catch (_) {}
});

document.getElementById('ctxExport').addEventListener('click', async () => {
  if (!sel) return;
  const dest = prompt('Save export zip to path:');
  if (!dest) return;
  try {
    const path = await call('export_site', { id: sel.id, dest });
    toast('Exported to ' + path);
  } catch (_) {}
});

document.getElementById('ctxDelete').addEventListener('click', async () => {
  if (!sel) return;
  if (!confirm('Delete "' + sel.name + '"? This cannot be undone.')) return;
  try {
    await call('delete_site', { id: sel.id });
    sites = sites.filter(s => s.id !== sel.id);
    sel = sites[0] || null;
    renderList();
    renderDetail();
    toast('Site deleted');
  } catch (_) {}
});

// ── Create site modal ──
const createModal = document.getElementById('createModal');
document.getElementById('addBtn').addEventListener('click', () => createModal.classList.add('open'));
document.getElementById('closeModal').addEventListener('click', closeModal);
document.getElementById('cancelCreate').addEventListener('click', closeModal);
createModal.addEventListener('click', e => { if (e.target === createModal) closeModal(); });

function closeModal() {
  createModal.classList.remove('open');
  document.getElementById('createForm').reset();
}

document.getElementById('submitCreate').addEventListener('click', async () => {
  const nameVal = document.getElementById('f-name').value.trim();
  if (!nameVal) { document.getElementById('f-name').focus(); return; }
  const btn = document.getElementById('submitCreate');
  btn.disabled = true;
  btn.textContent = 'Creating…';
  try {
    const opts = {
      name: nameVal,
      phpVersion: document.getElementById('f-php').value.trim() || null,
      wpVersion: document.getElementById('f-wp').value.trim() || null,
      title: document.getElementById('f-title').value.trim() || nameVal,
      adminUser: document.getElementById('f-admin').value,
      adminPassword: document.getElementById('f-pass').value,
      adminEmail: document.getElementById('f-email').value,
    };
    const created = await call('create_site', { opts });
    sites.push(created);
    sel = created;
    closeModal();
    renderList();
    renderDetail();
    toast('Site created: ' + created.name);
  } catch (_) {
  } finally {
    btn.disabled = false;
    btn.textContent = 'Create site';
  }
});

// ── PHP version change ──
document.getElementById('ovPhpBtn').addEventListener('click', () => {
  if (!sel) return;
  const v = prompt('Enter new PHP version (e.g. 8.5.5, 7.4.33, 5.6.40):', sel.phpVersion);
  if (!v || !v.trim()) return;
  changePhp(v.trim());
});
document.getElementById('ovPhpUpdate').addEventListener('click', () => {
  if (!sel) return;
  const v = prompt('Enter PHP version to switch to:', sel.phpVersion);
  if (!v || !v.trim()) return;
  changePhp(v.trim());
});

async function changePhp(version) {
  try {
    toast('Switching PHP to ' + version + '…');
    const updated = await call('change_php_version', { id: sel.id, version });
    patchSite(updated);
    toast('PHP switched to ' + updated.phpVersion);
  } catch (_) {}
}

// ── SSL trust ──
document.getElementById('ovTrustBtn').addEventListener('click', async () => {
  try {
    toast('Installing CA certificate…');
    await call('trust_ssl', {});
    toast('CA certificate trusted — browser restart may be needed');
  } catch (_) {}
});

// ── Web server (nginx only — informational) ──
document.getElementById('ovWebserverBtn').addEventListener('click', () => {
  toast('Only nginx is supported as web server');
});

// ── One-click admin toggle ──
document.getElementById('ov-oneclick').addEventListener('change', e => {
  if (!sel) { e.target.checked = false; return; }
  const on = e.target.checked;
  sel.oneclickEnabled = on;
  toast('One-click admin ' + (on ? 'enabled' : 'disabled'));
});

// ── Helpers ──
function patchSite(updated) {
  const i = sites.findIndex(s => s.id === updated.id);
  if (i !== -1) sites[i] = updated;
  if (sel && sel.id === updated.id) sel = updated;
  renderList();
  renderDetail();
}

function esc(s) {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

// ── Initialise ──
async function refresh() {
  try {
    sites = await call('list_sites', {});
  } catch (_) {
    sites = [];
  }
  if (sel) sel = sites.find(s => s.id === sel.id) || null;
  renderList();
  renderDetail();
}

refresh();
