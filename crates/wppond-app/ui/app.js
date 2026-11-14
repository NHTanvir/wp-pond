// WP Pond — modern frontend. Talks to the Rust engine over the Tauri bridge.
const invoke = window.__TAURI__.core.invoke;

// ── Version option lists (also used to populate the create form) ──
// Fallback only. The real list is fetched from upstream at startup (hundreds of
// releases); these are used if that request fails so the picker is never empty.
const PHP_VERSIONS_FALLBACK = [
  '8.5.5', '8.4.20', '8.3.30', '8.2.28', '8.1.32',
  '8.0.30', '7.4.33', '7.3.33', '7.2.34', '7.1.33', '7.0.33', '5.6.40',
];
let PHP_VERSIONS = PHP_VERSIONS_FALLBACK.slice();
// Fallback only, same as PHP: the real list comes from wordpress.org at startup.
const WP_VERSIONS_FALLBACK = [
  'latest', '6.8.2', '6.7.2', '6.6.2', '6.5.5', '6.4.3',
  '6.3.4', '6.0.9', '5.9.10', '5.8.10', '5.6.14', '5.0.21', '4.9.26',
];
let WP_VERSIONS = WP_VERSIONS_FALLBACK.slice();

// ── State ──
let sites = [];
let sel = null;
// Per-site reachability, keyed by site id. A site can be "running" and still
// not load: the hosts entry and ports 80/443 are outside the app's privileges.
let accessById = {};
let filter = '';
let activeTab = 'overview';

const $ = (id) => document.getElementById(id);

// ── Toast ──
const toastEl = $('toast');
let toastTimer;
// `ms` of 0 keeps the message up until something replaces it — a switch can
// run for a minute, and a message that vanishes after three seconds left the
// window looking idle until the operation abruptly finished.
function toast(msg, kind, ms) {
  clearTimeout(toastTimer);
  toastEl.innerHTML = '<span class="tdot"></span>' + esc(msg);
  toastEl.className = 'show' + (kind ? ' ' + kind : '');
  const hold = (ms === undefined) ? 3000 : ms;
  if (hold > 0) toastTimer = setTimeout(() => (toastEl.className = ''), hold);
}
function errMsg(e) {
  if (e && e.kind) return (e.detail || e.kind);
  return typeof e === 'string' ? e : JSON.stringify(e);
}

// ── Tauri bridge ──
async function call(cmd, args) {
  try {
    return await invoke(cmd, args || {});
  } catch (e) {
    toast(errMsg(e), 'err');
    throw e;
  }
}

// ── Generic dialog system (replaces window.prompt / confirm / alert) ──
const dlg = $('dialog');
const dlgModal = dlg.querySelector('.modal');
let dlgResolve = null;

// One modal serves every dialog, so the picker's height and layout have to come
// off again — otherwise the next confirmation inherits a 620px-tall box.
function resetDialogShape() {
  dlgModal.classList.remove('tall');
  $('dlg-body').classList.remove('is-picker');
}

function closeDialog(value) {
  dlg.classList.remove('show');
  resetDialogShape();
  const r = dlgResolve; dlgResolve = null;
  if (r) r(value);
}
$('dlg-x').addEventListener('click', () => closeDialog(null));
$('dlg-cancel').addEventListener('click', () => closeDialog(null));
dlg.addEventListener('click', (e) => { if (e.target === dlg) closeDialog(null); });

function confirmDialog(title, message, okLabel, danger) {
  return new Promise((resolve) => {
    dlgResolve = resolve;
    $('dlg-title').textContent = title;
    $('dlg-body').innerHTML = '<p class="dlg-msg">' + esc(message) + '</p>';
    const ok = $('dlg-ok');
    ok.textContent = okLabel || 'Confirm';
    ok.className = 'btn ' + (danger ? 'btn-danger' : 'btn-primary');
    ok.onclick = () => closeDialog(true);
    dlg.classList.add('show');
  });
}

function promptDialog(title, label, value, okLabel) {
  return new Promise((resolve) => {
    dlgResolve = resolve;
    $('dlg-title').textContent = title;
    $('dlg-body').innerHTML =
      '<div class="field"><label>' + esc(label) + '</label><input id="dlg-input" autocomplete="off"></div>';
    const input = $('dlg-input');
    input.value = value || '';
    const ok = $('dlg-ok');
    ok.textContent = okLabel || 'OK';
    ok.className = 'btn btn-primary';
    ok.onclick = () => closeDialog(input.value);
    input.addEventListener('keydown', (e) => { if (e.key === 'Enter') closeDialog(input.value); });
    dlg.classList.add('show');
    setTimeout(() => { input.focus(); input.select(); }, 30);
  });
}

// ── Searchable version picker ──────────────────────────────────────────────
// A plain <select> of 340 PHP releases is unusable, so this filters as you type:
// "8.1" narrows to every 8.1.x, "8.1.2" narrows further. Any exact x.y.z may be
// typed even if it is absent from the index — provisioning builds the download
// URL from the string, so unlisted versions still resolve.
const isExactVersion = (v) => /^\d+\.\d+\.\d+$/.test(v.trim());
// WordPress numbers a first release without a patch component ("7.1", then
// "7.1.1"), so its picker must accept two parts as complete.
const isWpVersion = (v) => /^\d+\.\d+(\.\d+){0,2}$/.test(v.trim());

function matchVersions(list, query) {
  const q = query.trim();
  if (!q) return list;
  const starts = [];
  const contains = [];
  for (const v of list) {
    if (v.startsWith(q)) starts.push(v);
    else if (v.includes(q)) contains.push(v);
  }
  return starts.concat(contains);
}

function attachCombo(input, listEl, getOptions, opts) {
  const onPick = (opts && opts.onPick) || (() => {});
  // The wording belongs to the field, not to the component: a version picker
  // and a domain-extension picker mean different things by "not in the list".
  const firstTag = (opts && 'firstTag' in opts) ? opts.firstTag : 'newest';
  // In the picker dialog the list is the dialog's content, not an overlay over
  // other fields, so it is never dismissed — closing it would leave an empty
  // panel and nothing to pick from.
  const alwaysOpen = !!(opts && opts.alwaysOpen);
  // The value the site is already on, tagged in the list so the picker opens
  // showing where you are among the others rather than only what you have.
  const markCurrent = (opts && opts.markCurrent) || null;
  const emptyText = (opts && opts.emptyText) || ((typed) =>
    isExactVersion(typed)
      ? 'Not in the index — will be downloaded directly if it exists.'
      : 'No matching version.');
  let active = -1;
  let shown = [];

  const close = () => {
    if (alwaysOpen) return;
    listEl.hidden = true;
    active = -1;
  };

  const render = () => {
    shown = matchVersions(getOptions(), input.value);
    if (!shown.length) {
      const typed = input.value.trim();
      listEl.innerHTML = '<div class="combo-empty">' + esc(emptyText(typed)) + '</div>';
      listEl.hidden = false;
      return;
    }
    if (active >= shown.length) active = shown.length - 1;
    listEl.innerHTML = shown
      .map((v, i) => {
        const label = (v === markCurrent)
          ? 'current'
          : ((firstTag && v === getOptions()[0]) ? firstTag : '');
        const tag = label ? '<span class="combo-tag">' + esc(label) + '</span>' : '';
        return (
          '<div class="combo-item' + (i === active ? ' is-active' : '') +
          '" data-v="' + esc(v) + '"><span>' + esc(v) + '</span>' + tag + '</div>'
        );
      })
      .join('');
    listEl.hidden = false;
    const cur = listEl.children[active];
    if (cur && cur.scrollIntoView) cur.scrollIntoView({ block: 'nearest' });
  };

  // Bring the current value into view once, when the list first appears: in a
  // list of hundreds it is otherwise hundreds of rows down and the picker looks
  // like it forgot what the site is on.
  const revealCurrent = () => {
    if (!markCurrent) return;
    const row = [...listEl.children].find((el) => el.dataset && el.dataset.v === markCurrent);
    if (row && row.scrollIntoView) row.scrollIntoView({ block: 'center' });
  };

  const commit = (v) => {
    input.value = v;
    close();
    onPick(v);
  };

  input.addEventListener('focus', render);
  input.addEventListener('input', () => {
    active = -1;
    render();
    onPick(input.value);
  });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (listEl.hidden) return render();
      active += e.key === 'ArrowDown' ? 1 : -1;
      if (active < 0) active = shown.length - 1;
      if (active >= shown.length) active = 0;
      render();
    } else if (e.key === 'Enter') {
      if (!listEl.hidden && active >= 0 && shown[active]) {
        e.preventDefault();
        commit(shown[active]);
      }
    } else if (e.key === 'Escape') {
      close();
    }
  });
  listEl.addEventListener('mousedown', (e) => {
    const item = e.target.closest('.combo-item');
    if (!item) return;
    e.preventDefault();
    commit(item.dataset.v);
  });
  input.addEventListener('blur', () => setTimeout(close, 120));

  if (alwaysOpen) {
    render();
    revealCurrent();
  }
  return { render, close, revealCurrent };
}

// Pull the real version index from the engine. Non-fatal: on failure the
// hardcoded fallback stays in place.
async function loadWpVersions() {
  try {
    const list = await invoke('list_wp_versions');
    if (Array.isArray(list) && list.length) WP_VERSIONS = list;
  } catch (e) {
    console.warn('WordPress version index unavailable, using fallback list:', e);
  }
  // The create form is populated from this list when it opens.
}

async function loadPhpVersions() {
  try {
    const list = await invoke('list_php_versions');
    if (Array.isArray(list) && list.length) PHP_VERSIONS = list;
  } catch (e) {
    console.warn('PHP version index unavailable, using fallback list:', e);
  }
  const hint = $('f-php-hint');
  if (hint) {
    hint.textContent =
      PHP_VERSIONS.length + ' versions available — type to filter (e.g. 8.1)';
  }
}

function searchSelectDialog(title, label, getOptions, current, okLabel, hint, isComplete) {
  const complete = isComplete || isExactVersion;
  return new Promise((resolve) => {
    dlgResolve = resolve;
    $('dlg-title').textContent = title;
    // The list is laid out in the dialog rather than floating over it: there are
    // hundreds of releases, and as a dropdown the list was clipped by the
    // dialog it hung inside, leaving a handful of rows visible with no way to
    // enlarge them. Here the dialog is given a real height and the list takes
    // what is left of it.
    dlgModal.classList.add('tall');
    $('dlg-body').classList.add('is-picker');
    // The box starts empty on purpose. Pre-filling it with the version the site
    // is already on filters the list down to that one row, so a picker over
    // hundreds of releases opened showing exactly one — the one you were
    // trying to change. The current release is tagged in the list and scrolled
    // to instead, which says the same thing without hiding the alternatives.
    $('dlg-body').innerHTML =
      '<div class="field"><label>' + esc(label) + '</label>' +
      '<div class="combo combo-inline"><input id="dlg-combo" type="text" autocomplete="off" spellcheck="false" ' +
      'placeholder="' + esc(current ? 'Search — currently ' + current : 'Search, e.g. 8.1') + '"/>' +
      '<div class="combo-list" id="dlg-combo-list"></div></div>' +
      (hint ? '<div class="hint">' + esc(hint) + '</div>' : '') +
      '</div>';
    const input = $('dlg-combo');
    const ok = $('dlg-ok');
    ok.textContent = okLabel || 'Apply';
    ok.className = 'btn btn-primary';
    const sync = () => {
      // A partial filter ("8.1") is not a version, so it must not be applied.
      ok.disabled = !complete(input.value);
    };
    const combo = attachCombo(input, $('dlg-combo-list'), getOptions, {
      onPick: sync,
      alwaysOpen: true,
      markCurrent: current || null,
    });
    // Picking a row is the gesture here, so it applies immediately rather than
    // filling the box and waiting for a second click on a button at the far
    // corner of a dialog this tall.
    $('dlg-combo-list').addEventListener('click', (e) => {
      const item = e.target.closest('.combo-item');
      if (item && complete(item.dataset.v)) closeDialog(item.dataset.v);
    });
    combo.render();
    combo.revealCurrent();
    sync();
    ok.onclick = () => {
      if (complete(input.value)) closeDialog(input.value.trim());
    };
    dlg.classList.add('show');
    setTimeout(() => input.focus(), 30);
  });
}

function selectDialog(title, label, options, current, okLabel) {
  return new Promise((resolve) => {
    dlgResolve = resolve;
    $('dlg-title').textContent = title;
    const opts = options.map((o) =>
      '<option value="' + esc(o) + '"' + (o === current ? ' selected' : '') + '>' + esc(o) + '</option>').join('');
    $('dlg-body').innerHTML =
      '<div class="field"><label>' + esc(label) + '</label><select id="dlg-select">' + opts + '</select></div>';
    const ok = $('dlg-ok');
    ok.textContent = okLabel || 'Apply';
    ok.className = 'btn btn-primary';
    ok.onclick = () => closeDialog($('dlg-select').value);
    dlg.classList.add('show');
  });
}

// ── Site list ──
function dotClass(s) { return ({ running: 'running', starting: 'starting', error: 'error' })[s] || ''; }
function statusText(s) {
  return ({ running: 'Running', starting: 'Starting…', error: 'Error', stopped: 'Stopped' })[s] || 'Stopped';
}

function renderList() {
  const listEl = $('siteList');
  const runCount = sites.filter((s) => s.status === 'running').length;
  $('runningCount').textContent = runCount + ' running · ' + sites.length + ' total';

  const shown = sites.filter((s) => !filter || s.name.toLowerCase().includes(filter));
  listEl.innerHTML = '';
  if (!sites.length) {
    listEl.innerHTML = '<div class="list-empty">No sites yet.<br>Click <strong>New</strong> to create one.</div>';
    return;
  }
  if (!shown.length) {
    listEl.innerHTML = '<div class="list-empty">No sites match “' + esc(filter) + '”.</div>';
    return;
  }
  shown.forEach((s) => {
    const el = document.createElement('div');
    el.className = 'site-item' + (sel && sel.id === s.id ? ' active' : '');
    el.innerHTML =
      '<span class="dot ' + dotClass(s.status) + '"></span>' +
      '<div class="si-text"><div class="si-name">' + esc(s.name) + '</div>' +
      '<div class="si-sub">' + esc(s.domain) + '</div></div>';
    const select = () => {
      sel = s;
      renderList();
      renderDetail();
      probeAccess(s.id);
    };
    el.addEventListener('click', select);
    // Right-clicking a site acts on that site, so it is selected first —
    // otherwise "Delete site" would delete whichever one happened to be open.
    el.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      if (!sel || sel.id !== s.id) select();
      openCtxMenu(e.clientX, e.clientY, true);
    });
    listEl.appendChild(el);
  });
}

// ── Detail ──
function renderDetail() {
  if (!sel) {
    $('emptyState').style.display = '';
    $('detailView').classList.remove('show');
    return;
  }
  $('emptyState').style.display = 'none';
  $('detailView').classList.add('show');

  const s = sel;
  const running = s.status === 'running';
  const starting = s.status === 'starting';

  $('dvName').textContent = s.name;
  const pill = $('dvPill');
  pill.textContent = statusText(s.status);
  pill.className = 'pill ' + (dotClass(s.status) || 'stopped');

  const dom = $('dvDomain');
  dom.textContent = s.domain;
  dom.href = s.url;

  const tb = $('toggleBtn'), ti = $('toggleIcon'), tl = $('toggleLabel');
  if (running) {
    tb.className = 'btn btn-danger';
    tl.textContent = 'Stop site';
    ti.innerHTML = '<rect x="6" y="5" width="4" height="14" rx="1" fill="currentColor"/><rect x="14" y="5" width="4" height="14" rx="1" fill="currentColor"/>';
  } else {
    tb.className = 'btn btn-primary';
    tl.textContent = starting ? 'Starting…' : 'Start site';
    ti.innerHTML = '<polygon points="6,4 20,12 6,20" fill="currentColor"/>';
  }
  tb.disabled = starting;

  $('ov-domain').textContent = s.domain;
  $('ov-https').checked = !!s.https;
  $('ov-scheme').textContent = s.https ? 'HTTPS · local CA' : 'HTTP';
  // Trusting the CA only matters once a site actually serves https.
  $('ovTrustBtn').hidden = !s.https;
  $('ov-php').textContent = 'PHP ' + s.phpVersion;
  $('ov-web').textContent = s.webServer === 'apache' ? 'Apache' : 'nginx';
  $('ov-db').textContent = dbLabel(s);
  $('ov-wp').textContent = (s.wpVersion && s.wpVersion !== '—') ? ('WordPress ' + s.wpVersion) : '—';

  const xd = !!s.xdebugEnabled;
  $('ov-xdebug').checked = xd;
  $('tools-xdebug').checked = xd;
  $('ov-xdebug-label').textContent = xd ? 'On' : 'Off';

  renderOneClick(s);

  $('db-name').textContent = s.name;
  $('db-ver').textContent = dbLabel(s);

  renderAccess();
}

function dbLabel(s) {
  return (s.dbEngine === 'mysql' ? 'MySQL ' : 'MariaDB ') + (s.dbVersion || '');
}

// ── Reachability banner ────────────────────────────────────────────────────
function hideAccess(banner) {
  // Cleared as well as hidden: the markup's placeholder title ("This site is
  // not reachable yet") and the previous site's list must not be what shows if
  // anything ever displays this element again.
  banner.hidden = true;
  $('accessTitle').textContent = '';
  $('accessList').innerHTML = '';
}

function renderAccess() {
  const banner = $('accessBanner');
  if (!sel) { hideAccess(banner); return; }
  const a = accessById[sel.id];
  // A site that is not started is not an access problem. The list already
  // shows it as stopped and the button beside it says Start — so a red panel
  // reading "will not load yet", blaming the front proxy and offering to ask
  // for a password, described nothing that was actually wrong.
  const running = a ? a.running : sel.status === 'running';
  if (!running) { hideAccess(banner); return; }
  // A probe supersedes whatever create/start reported: those warnings describe
  // the moment the site was made, and acting on them (or simply starting the
  // site) is what makes them untrue. Falling back to them when the probe says
  // "ok" left a working site showing "will not load yet" indefinitely.
  const messages = a ? (a.ok ? [] : a.messages) : (sel.warnings || []);
  if (a && a.ok) sel.warnings = [];
  if (!messages.length) { hideAccess(banner); return; }
  // The site's own URL, not an assumed scheme: http sites were being told that
  // their https address would not load.
  $('accessTitle').textContent = (sel.url || sel.domain) + ' will not load yet';
  $('accessList').innerHTML = messages.map((m) => '<li>' + esc(m) + '</li>').join('');
  banner.classList.remove('ok');
  $('accessFix').hidden = false;
  banner.hidden = false;
}

// Services bind their ports over a few hundred milliseconds, and each retry is
// a fresh look rather than a cached verdict.
const ACCESS_RETRY_MS = [1200, 2500, 5000];

async function probeAccess(id, attempt) {
  attempt = attempt || 0;
  try {
    accessById[id] = await invoke('site_access', { id });
  } catch (e) {
    console.warn('access probe failed', e);
    return;
  }
  if (sel && sel.id === id) renderAccess();
  // A probe can land while a service is still binding, and a banner claiming a
  // working site is broken is far worse than one that appears a moment late —
  // so keep looking while it still reports trouble. Only for a site that is
  // meant to be up: a stopped site would never change its answer.
  const a = accessById[id];
  if (a && a.running && !a.ok && attempt < ACCESS_RETRY_MS.length) {
    setTimeout(() => probeAccess(id, attempt + 1), ACCESS_RETRY_MS[attempt]);
  }
}

$('accessFix').addEventListener('click', async () => {
  if (!sel) return;
  const id = sel.id;
  const btn = $('accessFix');
  btn.disabled = true;
  btn.innerHTML = '<span class="spin"></span> Fixing…';
  try {
    const a = await call('fix_site_access', { id });
    accessById[id] = a;
    // The probe supersedes whatever create/start reported.
    const site = sites.find((s) => s.id === id);
    if (site) site.warnings = [];
    if (sel && sel.id === id) renderAccess();
    toast(a.ok ? 'Site is reachable now' : 'Some things still need attention', a.ok ? 'ok' : 'err');
  } catch (_) {
  } finally {
    btn.disabled = false;
    btn.textContent = 'Fix site access';
  }
});

// ── Tabs ──
document.querySelectorAll('.tab').forEach((btn) => {
  btn.addEventListener('click', () => {
    activeTab = btn.dataset.tab;
    document.querySelectorAll('.tab').forEach((b) => b.classList.toggle('active', b === btn));
    document.querySelectorAll('.pane').forEach((p) => p.classList.toggle('active', p.id === 'pane-' + activeTab));
  });
});

// ── Start / stop ──
// Named rather than inline because the right-click menu offers the same action,
// and two copies of it would drift apart.
async function toggleSelectedSite() {
  if (!sel) return;
  const wasRunning = sel.status === 'running';
  // optimistic "starting" feedback
  if (!wasRunning) { sel.status = 'starting'; renderList(); renderDetail(); }
  try {
    const updated = await call(wasRunning ? 'stop_site' : 'start_site', { id: sel.id });
    patchSite(updated);
    toast(wasRunning ? 'Site stopped' : 'Site started', 'ok');
    // The cached verdict describes the state we just left.
    delete accessById[updated.id];
    probeAccess(updated.id);
  } catch (_) { await refresh(); }
}
$('toggleBtn').addEventListener('click', toggleSelectedSite);

// ── Quick actions ──
$('openSiteBtn').addEventListener('click', () => { if (sel) call('open_url', { url: sel.url }).catch(() => {}); });
$('dvDomain').addEventListener('click', (e) => { e.preventDefault(); if (sel) call('open_url', { url: sel.url }).catch(() => {}); });
// ── One-click admin ──
// Laid out the way the rest of the Overview is: a toggle in its own row, and the
// account to use beside it. Off, WP Admin opens the login form; on, it opens an
// already-authenticated session as the selected user. The choice is per site.
const adminUsersById = {}; // site id -> [login]

function oneClickOn(id) {
  try {
    return window.localStorage.getItem('wppond.oneclick.' + id) === '1';
  } catch (_) { return false; }
}
function setOneClick(id, on) {
  try { window.localStorage.setItem('wppond.oneclick.' + id, on ? '1' : '0'); } catch (_) {}
}
function chosenAdmin(id) {
  try { return window.localStorage.getItem('wppond.admin.' + id) || null; } catch (_) { return null; }
}
function setChosenAdmin(id, login) {
  try { window.localStorage.setItem('wppond.admin.' + id, login); } catch (_) {}
}

function fillAdminSelect(id, users) {
  const sel1 = $('ov-admin-user');
  const chosen = chosenAdmin(id);
  sel1.innerHTML = users
    .map((u) => '<option value="' + esc(u) + '"' + (u === chosen ? ' selected' : '') + '>' + esc(u) + '</option>')
    .join('');
  if (!chosen && users.length) setChosenAdmin(id, users[0]);
}

function renderOneClick(site) {
  const on = oneClickOn(site.id);
  $('ov-oneclick').checked = on;
  const picker = $('ov-admin-user');
  picker.hidden = !on;
  $('ov-oneclick-hint').textContent = on
    ? 'WP Admin opens signed in as this user'
    : 'Open WP Admin already logged in';
  if (on) {
    const cached = adminUsersById[site.id];
    if (cached) fillAdminSelect(site.id, cached);
    else {
      // Show the remembered account immediately; the real list needs the site
      // running, so it is only fetched when the user opens the dropdown.
      const chosen = chosenAdmin(site.id);
      picker.innerHTML = chosen ? '<option value="' + esc(chosen) + '">' + esc(chosen) + '</option>' : '';
    }
  }
}

$('ov-oneclick').addEventListener('change', async (e) => {
  if (!sel) return;
  const id = sel.id;
  const on = e.target.checked;
  if (!on) {
    setOneClick(id, false);
    renderOneClick(sel);
    return;
  }
  e.target.disabled = true;
  try {
    // Reading the user list needs the site's database, so this starts it.
    const users = await call('list_admin_users', { id });
    adminUsersById[id] = users;
    setOneClick(id, true);
    fillAdminSelect(id, users);
    renderOneClick(sel);
    toast('One-click admin on', 'ok');
  } catch (_) {
    e.target.checked = false;
    setOneClick(id, false);
    renderOneClick(sel);
  } finally {
    e.target.disabled = false;
  }
});

// Refresh the list when the dropdown is opened, so a user added inside
// WordPress since the toggle was switched on still appears.
$('ov-admin-user').addEventListener('mousedown', async () => {
  if (!sel || adminUsersById[sel.id]) return;
  const id = sel.id;
  try {
    adminUsersById[id] = await call('list_admin_users', { id });
    if (sel && sel.id === id) fillAdminSelect(id, adminUsersById[id]);
  } catch (_) {}
});

$('ov-admin-user').addEventListener('change', (e) => {
  if (!sel) return;
  setChosenAdmin(sel.id, e.target.value);
  toast('WP Admin will sign in as ' + e.target.value, 'ok');
});

$('wpAdminBtn').addEventListener('click', async () => {
  if (!sel) return;
  const id = sel.id;
  // Off means off: open the login form, exactly as the browser would.
  if (!oneClickOn(id)) {
    call('open_url', { url: sel.adminUrl }).catch(() => {});
    return;
  }
  const btn = $('wpAdminBtn');
  btn.disabled = true;
  try {
    const url = await invoke('wp_admin_login', { id, user: chosenAdmin(id) });
    await call('open_url', { url });
  } catch (e) {
    console.warn('one-click login unavailable, opening the login form:', e);
    toast('Opening the login form — ' + errMsg(e));
    try { await call('open_url', { url: sel.adminUrl }); } catch (_) {}
  } finally {
    btn.disabled = false;
  }
});

$('folderBtn').addEventListener('click', () => { if (sel) call('open_folder', { id: sel.id }).catch(() => {}); });
$('shellBtn').addEventListener('click', () => { if (sel) call('open_shell', { id: sel.id }).catch(() => {}); });

// ── Xdebug ──
async function applyXdebug(on) {
  if (!sel) return;
  const prev = !!sel.xdebugEnabled;
  $('ov-xdebug').checked = on; $('tools-xdebug').checked = on; $('ov-xdebug-label').textContent = on ? 'On' : 'Off';
  try {
    await call('set_xdebug', { id: sel.id, on });
    sel.xdebugEnabled = on;
    toast('Xdebug ' + (on ? 'enabled' : 'disabled'), 'ok');
  } catch (_) {
    $('ov-xdebug').checked = prev; $('tools-xdebug').checked = prev; $('ov-xdebug-label').textContent = prev ? 'On' : 'Off';
  }
}
$('ov-xdebug').addEventListener('change', (e) => applyXdebug(e.target.checked));
$('tools-xdebug').addEventListener('change', (e) => applyXdebug(e.target.checked));

// ── PHP version change ──
async function changePhp() {
  if (!sel) return;
  const v = await searchSelectDialog(
    'Change PHP version',
    'PHP version for ' + sel.name,
    () => PHP_VERSIONS,
    sel.phpVersion,
    'Switch',
    PHP_VERSIONS.length + ' versions available — type to filter (e.g. 8.1)'
  );
  if (!v || v === sel.phpVersion) return;
  toast('Switching to PHP ' + v + '…', null, 0);
  try {
    const updated = await call('change_php_version', { id: sel.id, version: v });
    patchSite(updated);
    toast('Now running PHP ' + updated.phpVersion, 'ok', 6000);
  } catch (_) {}
}
$('ovChangePhp').addEventListener('click', changePhp);

// ── WordPress version change ──
async function changeWp() {
  if (!sel) return;
  const current = (sel.wpVersion && sel.wpVersion !== '—') ? sel.wpVersion : '';
  const releases = WP_VERSIONS.filter(isWpVersion);
  const v = await searchSelectDialog(
    'Change WordPress version',
    'WordPress version for ' + sel.name,
    () => releases,
    current,
    'Switch',
    releases.length + ' releases available — type to filter (e.g. 6.8)',
    isWpVersion
  );
  if (!v || v === current) return;
  toast('Moving to WordPress ' + v + '… this replaces core and migrates the database', null, 0);
  try {
    const updated = await call('change_wp_version', { id: sel.id, version: v });
    patchSite(updated);
    toast('Now running WordPress ' + updated.wpVersion, 'ok', 6000);
  } catch (_) {}
}
$('ovChangeWp').addEventListener('click', changeWp);

// ── Web server change ──
async function changeWebServer() {
  if (!sel) return;
  let options = [];
  try {
    options = await call('list_web_servers', {});
  } catch (_) { return; }
  const usable = options.filter((o) => o.available);
  if (usable.length < 2) {
    const missing = options.find((o) => !o.available);
    toast(missing ? missing.label + ': ' + missing.note : 'No other web server available');
    return;
  }
  const labels = usable.map((o) => o.label);
  const current = usable.find((o) => o.id === sel.webServer);
  const picked = await selectDialog(
    'Change web server',
    'Web server for ' + sel.name,
    labels,
    current ? current.label : labels[0],
    'Switch'
  );
  if (!picked) return;
  const chosen = usable.find((o) => o.label === picked);
  if (!chosen || chosen.id === sel.webServer) return;
  toast('Switching to ' + chosen.label + '…' +
    (chosen.id === 'apache' ? ' it is downloaded the first time' : ''), null, 0);
  try {
    const updated = await call('change_web_server', { id: sel.id, server: chosen.id });
    patchSite(updated);
    toast('Now served by ' + (updated.webServer === 'apache' ? 'Apache' : 'nginx'), 'ok', 6000);
  } catch (_) { await refresh(); }
}
$('ovChangeWeb').addEventListener('click', changeWebServer);

// ── Database engine / version change ──
// Engine and version are chosen together: each engine publishes its own
// releases, so picking one without the other would offer versions that do not
// exist for it.
const DB_VERSIONS = {};
async function dbVersionsFor(engine) {
  if (!DB_VERSIONS[engine]) {
    try {
      const list = await invoke('list_db_versions', { engine });
      DB_VERSIONS[engine] = Array.isArray(list) ? list : [];
    } catch (e) {
      console.warn('database version index unavailable:', e);
      DB_VERSIONS[engine] = [];
    }
  }
  return DB_VERSIONS[engine];
}

function databaseDialog(site, engines, versionsFor) {
  return new Promise((resolve) => {
    dlgResolve = resolve;
    $('dlg-title').textContent = 'Change database';
    const opts = engines.map((e) =>
      '<option value="' + esc(e.id) + '"' + (e.id === site.dbEngine ? ' selected' : '') +
      (e.available ? '' : ' disabled') + '>' + esc(e.label) + (e.available ? '' : ' — unavailable') +
      '</option>').join('');
    $('dlg-body').innerHTML =
      '<div class="field"><label>Engine</label><select id="dlg-engine">' + opts + '</select>' +
      '<div class="hint" id="dlg-engine-note"></div></div>' +
      '<div class="field"><label>Version</label>' +
      '<div class="combo"><input id="dlg-dbver" type="text" autocomplete="off" spellcheck="false" ' +
      'placeholder="Search, e.g. 11.8"/><div class="combo-list" id="dlg-dbver-list" hidden></div></div>' +
      '<div class="hint">Moving between engines exports the database and loads it into the ' +
      'new one. If anything fails the site is left exactly as it is.</div></div>';

    const engineSel = $('dlg-engine');
    const verInput = $('dlg-dbver');
    const ok = $('dlg-ok');
    ok.textContent = 'Switch';
    ok.className = 'btn btn-primary';
    let list = [];

    const sync = () => { ok.disabled = !isExactVersion(verInput.value); };
    const loadVersions = async (engine, preferred) => {
      $('dlg-engine-note').textContent =
        (engines.find((e) => e.id === engine) || {}).note || '';
      list = await versionsFor(engine);
      verInput.value = (preferred && list.includes(preferred)) ? preferred : (list[0] || '');
      sync();
    };
    attachCombo(verInput, $('dlg-dbver-list'), () => list, { onPick: sync });
    engineSel.addEventListener('change', () => loadVersions(engineSel.value, null));
    loadVersions(site.dbEngine, site.dbVersion);

    ok.onclick = () => {
      if (isExactVersion(verInput.value)) {
        closeDialog({ engine: engineSel.value, version: verInput.value.trim() });
      }
    };
    dlg.classList.add('show');
  });
}

async function changeDatabase() {
  if (!sel) return;
  let engines = [];
  try {
    engines = await call('list_db_engines', {});
  } catch (_) { return; }
  const picked = await databaseDialog(sel, engines, dbVersionsFor);
  if (!picked) return;
  if (picked.engine === sel.dbEngine && picked.version === sel.dbVersion) return;
  const label = (picked.engine === 'mysql' ? 'MySQL ' : 'MariaDB ') + picked.version;
  toast('Moving the database to ' + label + '… it is downloaded the first time', null, 0);
  try {
    const updated = await call('change_database', {
      id: sel.id, engine: picked.engine, version: picked.version,
    });
    patchSite(updated);
    toast('Now running ' + dbLabel(updated), 'ok', 6000);
  } catch (_) { await refresh(); }
}
$('ovChangeDb').addEventListener('click', changeDatabase);

// ── HTTPS on/off ──
// A new site is plain http on purpose: https means the browser has to trust a
// local CA first, and until it does, every page is an interstitial. Turning it
// on moves WordPress's own WP_HOME/WP_SITEURL with it, since otherwise every
// request redirects to the scheme the site is no longer served over.
$('ov-https').addEventListener('change', async (e) => {
  if (!sel) return;
  const on = e.target.checked;
  const id = sel.id;
  e.target.disabled = true;
  try {
    const updated = await call('set_site_https', { id, on });
    patchSite(updated);
    probeAccess(id);
    if (on) {
      toast('Now serving https — trust the certificate if the browser warns', 'ok');
    } else {
      toast('Now serving http', 'ok');
    }
  } catch (_) {
    e.target.checked = !on;
  } finally {
    e.target.disabled = false;
  }
});

// ── SSL trust ──
$('ovTrustBtn').addEventListener('click', async () => {
  const ok = await confirmDialog('Trust local certificate',
    'Install WP Pond’s local certificate authority into the system trust store so https://*.local sites load without warnings. This will ask for administrator approval.', 'Trust');
  if (!ok) return;
  toast('Installing certificate…');
  try {
    const problems = await call('trust_ssl', {});
    if (problems && problems.length) {
      // Browsers keep their own store; if that part failed the site still shows
      // a warning, so it has to be said rather than toasted away.
      await confirmDialog('Certificate partly installed', problems.join('\n\n'), 'Close');
    } else {
      // Chrome and Firefox read their certificate store once, in the browser
      // process, at startup — and Chrome's "continue running background apps"
      // keeps that process alive after the last window closes, so "close the
      // window" is not enough and the site keeps showing a warning.
      await confirmDialog(
        'Certificate installed',
        'Now quit your browser completely and start it again — closing the ' +
          'window is not enough, because the certificate store is only read ' +
          'when the browser process starts.\n\nOn Chrome, "Continue running ' +
          'background apps when Chrome is closed" keeps it running after the ' +
          'last window closes; quit from the menu, or run: pkill chrome',
        'Got it'
      );
    }
  } catch (_) {}
});

// ── Change domain ──
// Moving a site also rewrites the URL inside WordPress's database, so this is a
// real operation on the site, not a label change: it can take a few seconds and
// it restarts the site's services.
$('ovChangeDomain').addEventListener('click', async () => {
  if (!sel) return;
  const next = await promptDialog('Change domain', 'New domain', sel.domain, 'Change');
  if (!next || next.trim() === sel.domain) return;
  const btn = $('ovChangeDomain');
  btn.disabled = true;
  btn.textContent = 'Changing…';
  try {
    const updated = await call('change_domain', { id: sel.id, domain: next.trim() });
    patchSite(updated);
    toast('Now at ' + updated.domain, 'ok');
    probeAccess(updated.id);
  } catch (_) {
  } finally {
    btn.disabled = false;
    btn.textContent = 'Change';
  }
});

// ── Mailpit / Adminer ──
// Mail belongs to a site, so it is reached from that site and nowhere else.
// The sidebar used to carry a mail button from when Mailpit was one global
// catcher on one fixed port pair; it survived the move to per-site capture as an
// app-level icon that quietly acted on whichever site happened to be selected.
async function openMailpit() {
  if (!sel) return;
  // Each site has its own catcher on its own port, so the URL comes back from
  // the engine rather than being a constant here.
  try { const url = await call('open_mailpit', { id: sel.id }); await call('open_url', { url }); toast('Mailpit opened', 'ok'); }
  catch (_) {}
}
$('mailpitBtn').addEventListener('click', openMailpit);
$('mailpitStopBtn').addEventListener('click', async () => {
  if (!sel) return;
  try { await call('stop_mailpit', { id: sel.id }); toast('Mailpit stopped', 'ok'); } catch (_) {}
});

async function openAdminer() {
  if (!sel) { toast('Select a site first'); return; }
  try { const url = await call('enable_adminer', { siteId: sel.id }); await call('open_url', { url }); toast('Adminer opened', 'ok'); }
  catch (_) {}
}
$('adminerBtn').addEventListener('click', openAdminer);
$('adminerBtn2').addEventListener('click', openAdminer);

$('navAbout').addEventListener('click', () =>
  confirmDialog('WP Pond', 'A fast, native local WordPress development environment — PHP, MariaDB and nginx, no Docker.\n\nVersion 0.1.0', 'Close'));

// ── Context menu ──
const ctx = $('ctxMenu');

// `onSite` is true when the menu was raised on a particular site rather than
// from the toolbar: the per-site actions are only meaningful then, and Import
// — which creates a site rather than acting on one — only belongs in the other.
function openCtxMenu(x, y, onSite) {
  const siteItems = ['ctxStartStop', 'ctxOpen', 'ctxAdmin', 'ctxFolder', 'ctxSepSite'];
  siteItems.forEach((id) => { $(id).hidden = !(onSite && sel); });
  $('ctxImport').hidden = !!onSite;
  if (sel) {
    $('ctxStartStopLabel').textContent = sel.status === 'running' ? 'Stop site' : 'Start site';
  }
  // Show it before measuring: a hidden menu has no size, and the flipping below
  // needs the real one or a menu opened near the bottom runs off the window.
  ctx.classList.add('show');
  const r = ctx.getBoundingClientRect();
  const left = Math.min(x, Math.max(8, innerWidth - r.width - 8));
  const top = (y + r.height > innerHeight - 8) ? Math.max(8, y - r.height) : y;
  ctx.style.left = left + 'px';
  ctx.style.top = top + 'px';
}

$('moreBtn').addEventListener('click', (e) => {
  e.stopPropagation();
  const r = e.currentTarget.getBoundingClientRect();
  openCtxMenu(Math.max(8, r.right - 188), r.bottom + 6, false);
});
document.addEventListener('click', () => ctx.classList.remove('show'));
// Right-clicking anywhere else dismisses it, the way a menu is expected to.
document.addEventListener('contextmenu', (e) => {
  if (!e.target.closest('.site-item')) ctx.classList.remove('show');
});

$('ctxStartStop').addEventListener('click', toggleSelectedSite);
$('ctxOpen').addEventListener('click', () => {
  if (sel) call('open_url', { url: sel.url }).catch(() => {});
});
$('ctxAdmin').addEventListener('click', () => {
  if (sel) call('open_url', { url: sel.adminUrl }).catch(() => {});
});
$('ctxFolder').addEventListener('click', () => {
  if (sel) call('open_folder', { id: sel.id }).catch(() => {});
});

$('ctxClone').addEventListener('click', async () => {
  if (!sel) return;
  const name = await promptDialog('Clone site', 'New site name', sel.name + '-copy', 'Clone');
  if (!name || !name.trim()) return;
  toast('Cloning…');
  try {
    const cloned = await call('clone_site', { id: sel.id, newName: name.trim() });
    sites.push(cloned); sel = cloned; renderList(); renderDetail();
    toast('Cloned as ' + cloned.name, 'ok');
  } catch (_) {}
});

// Import: the other half of Export, which had a backend and no way in.
$('ctxImport').addEventListener('click', async () => {
  const zip = await promptDialog('Import site', 'Path to an exported .zip', '', 'Next');
  if (!zip || !zip.trim()) return;
  const name = await promptDialog(
    'Import site',
    'New site name',
    zip.trim().split(/[\\/]/).pop().replace(/\.zip$/i, ''),
    'Import'
  );
  if (!name || !name.trim()) return;
  toast('Importing…');
  try {
    const site = await call('import_site', { zip: zip.trim(), name: name.trim() });
    sites.push(site); sel = site; renderList(); renderDetail();
    toast('Imported as ' + site.name, 'ok');
    probeAccess(site.id);
  } catch (_) {}
});

$('ctxExport').addEventListener('click', async () => {
  if (!sel) return;
  const dest = await promptDialog('Export site', 'Save .zip to path', sel.name + '.zip', 'Export');
  if (!dest || !dest.trim()) return;
  toast('Exporting…');
  try { const path = await call('export_site', { id: sel.id, dest: dest.trim() }); toast('Exported to ' + path, 'ok'); } catch (_) {}
});

$('ctxDelete').addEventListener('click', async () => {
  if (!sel) return;
  const ok = await confirmDialog('Delete site', 'Permanently delete “' + sel.name + '” and all of its files? This cannot be undone.', 'Delete', true);
  if (!ok) return;
  try {
    const warnings = await call('delete_site', { id: sel.id });
    sites = sites.filter((s) => s.id !== sel.id);
    sel = sites[0] || null;
    renderList(); renderDetail();
    // The site is gone either way. These describe the sites that remain: if
    // regenerating the front proxy failed, their routes went with it, and the
    // message is the one that names the fix. Held longer than an ordinary
    // toast, since it is the only place it is said.
    if (Array.isArray(warnings) && warnings.length) toast(warnings[0], 'warn', 8000);
    else toast('Site deleted', 'ok');
  } catch (_) {}
});

// ── Search ──
$('searchInput').addEventListener('input', (e) => { filter = e.target.value.trim().toLowerCase(); renderList(); });

// ── Create modal ──
const createModal = $('createModal');
// ── Blueprints ──
// A blueprint is a saved PHP + WordPress pair. The engine has stored them all
// along with nothing able to read or write them; this is the way in.
let BLUEPRINTS = [];

async function loadBlueprints() {
  try {
    BLUEPRINTS = await invoke('list_blueprints') || [];
  } catch (e) {
    console.warn('blueprints unavailable:', e);
    BLUEPRINTS = [];
  }
  $('f-blueprint').innerHTML =
    '<option value="">None — choose versions below</option>' +
    BLUEPRINTS.map((b, i) =>
      '<option value="' + i + '">' + esc(b.name) + ' — PHP ' + esc(b.php_version) +
      ', WordPress ' + esc(b.wp_version) + '</option>').join('');
}

$('f-blueprint').addEventListener('change', (e) => {
  const b = BLUEPRINTS[Number(e.target.value)];
  if (!b) return;
  $('f-php').value = b.php_version;
  // The WordPress list is a <select>; add the value if it is not among them.
  const wp = $('f-wp');
  if (![...wp.options].some((o) => o.value === b.wp_version)) {
    wp.add(new Option(b.wp_version, b.wp_version));
  }
  wp.value = b.wp_version;
  toast('Using blueprint ' + b.name);
});

$('saveBlueprintBtn').addEventListener('click', async (e) => {
  e.preventDefault();
  const php = $('f-php').value.trim();
  const wp = $('f-wp').value;
  if (!isExactVersion(php)) { toast('Pick a full PHP version first'); return; }
  const name = await promptDialog('Save blueprint', 'Name', 'PHP ' + php + ' + WP ' + wp, 'Save');
  if (!name || !name.trim()) return;
  try {
    await call('create_blueprint', { name: name.trim(), phpVersion: php, wpVersion: wp });
    await loadBlueprints();
    toast('Blueprint saved', 'ok');
  } catch (_) {}
});

function openCreate() {
  // populate version selects
  $('f-php').value = PHP_VERSIONS[0] || '8.5.5';
  // "Latest" first, then every release newest-first. The word on its own says
  // nothing about what is about to be installed, so the option is labelled
  // with the release it resolves to — "7.1.1 (Latest)" — and that release is
  // not repeated further down the list.
  const releases = WP_VERSIONS.filter(isWpVersion);
  const newest = releases[0] || '';
  const wpOpts = [{ value: 'latest', label: newest ? newest + ' (Latest)' : 'Latest' }]
    .concat(releases.slice(newest ? 1 : 0).map((v) => ({ value: v, label: v })));
  $('f-wp').innerHTML = wpOpts
    .map((o) => '<option value="' + esc(o.value) + '">' + esc(o.label) + '</option>')
    .join('');
  loadBlueprints();
  // The form keeps whatever was last typed, so the address hint has to be
  // brought back into agreement with it rather than showing a stale domain.
  refreshDomainPreview();
  createModal.classList.add('show');
  setTimeout(() => $('f-name').focus(), 30);
}
function closeCreate() { createModal.classList.remove('show'); }
$('addBtn').addEventListener('click', openCreate);
$('addBtn2').addEventListener('click', openCreate);
$('emptyCreate').addEventListener('click', openCreate);
$('closeCreate').addEventListener('click', closeCreate);
$('cancelCreate').addEventListener('click', closeCreate);
createModal.addEventListener('click', (e) => { if (e.target === createModal) closeCreate(); });

function slugify(s) { return s.trim().toLowerCase().replace(/[^a-z0-9-]+/g, '-').replace(/^-+|-+$/g, ''); }

// Suggestions, not a menu. Any extension may be typed — these are the ones that
// resolve locally without surprises. `.dev` and `.app` are deliberately absent:
// browsers force HTTPS on them from the preload list, so a plain-HTTP site on
// one cannot load. Typing one is still allowed; the engine says what will happen.
const TLD_SUGGESTIONS = ['.local', '.test', '.localhost', '.site', '.wp'];

// What the user typed, as a domain extension: a leading dot is implied rather
// than demanded, since "test" and ".test" plainly mean the same thing here.
function normalizeTld(raw) {
  const t = (raw || '').trim().toLowerCase().replace(/^\.+/, '').replace(/\.+$/, '');
  return t ? '.' + t : '';
}
function newSiteDomain() {
  return (slugify($('f-name').value) || 'my-blog') + (normalizeTld($('f-tld').value) || '.local');
}
function refreshDomainPreview() { $('f-domain-preview').textContent = newSiteDomain(); }
$('f-name').addEventListener('input', refreshDomainPreview);
$('f-tld').addEventListener('input', refreshDomainPreview);
attachCombo($('f-tld'), $('f-tld-list'), () => TLD_SUGGESTIONS, {
  firstTag: 'default',
  emptyText: (typed) => normalizeTld(typed)
    ? 'Use ' + normalizeTld(typed) + ' — any extension works locally.'
    : 'Type an extension, e.g. .test',
  onPick: refreshDomainPreview,
});

$('submitCreate').addEventListener('click', async () => {
  const nameVal = $('f-name').value.trim();
  if (!nameVal) { $('f-name').focus(); toast('Enter a site name'); return; }
  // The picker filters as you type, so the field can still hold a partial
  // query like "8.1" when the user submits without choosing a match.
  if (!isExactVersion($('f-php').value)) {
    $('f-php').focus();
    toast('Pick a full PHP version, e.g. 8.1.32');
    return;
  }
  const btn = $('submitCreate');
  btn.disabled = true;
  btn.innerHTML = '<span class="spin"></span> Creating…';
  try {
    const opts = {
      name: nameVal,
      domain: newSiteDomain(),
      phpVersion: $('f-php').value,
      wpVersion: $('f-wp').value,
      title: $('f-title').value.trim() || nameVal,
      adminUser: $('f-admin').value,
      adminPassword: $('f-pass').value,
      adminEmail: $('f-email').value,
    };
    const created = await call('create_site', { opts });
    sites.push(created); sel = created; closeCreate(); renderList(); renderDetail();
    toast('Site created: ' + created.name, 'ok');
    probeAccess(created.id);
  } catch (_) {
  } finally {
    btn.disabled = false;
    btn.textContent = 'Create site';
  }
});

// ── Helpers ──
function patchSite(updated) {
  const i = sites.findIndex((s) => s.id === updated.id);
  if (i !== -1) sites[i] = updated;
  if (sel && sel.id === updated.id) sel = updated;
  renderList(); renderDetail();
}
function esc(s) {
  return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
}

// ── Progress from long operations ──
// Acquiring a runtime is the slow part of creating a site or changing a
// version. The engine reports it; without showing that, the app looks stuck
// for a minute even though it is answering everything else.
if (window.__TAURI__ && window.__TAURI__.event) {
  window.__TAURI__.event.listen('wppond://progress', (e) => {
    const p = e.payload || {};
    const what = (p.action || 'Working') + (p.label ? ' ' + p.label : '');
    // The last event of an operation is its result: "Now running PHP 7.3.31".
    if (p.done) { toast(what, 'ok', 5000); return; }
    const pct = (typeof p.percent === 'number') ? ' ' + p.percent + '%' : '…';
    toast(what + pct, null, 0);
  }).catch((err) => console.warn('progress events unavailable:', err));
}

// ── Init ──
async function refresh() {
  try { sites = await call('list_sites', {}); } catch (_) { sites = []; }
  if (sel) sel = sites.find((s) => s.id === sel.id) || null;
  renderList(); renderDetail();
  if (sel) probeAccess(sel.id);
}
attachCombo($('f-php'), $('f-php-list'), () => PHP_VERSIONS);
loadPhpVersions();
loadWpVersions();
refresh();
