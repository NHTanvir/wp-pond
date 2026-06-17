// WP Pond frontend — talks to the Rust engine via the Tauri command bridge.
const invoke = window.__TAURI__.core.invoke;

const listEl = document.getElementById("list");
const form = document.getElementById("createForm");
const toastEl = document.getElementById("toast");

function toast(msg, isErr) {
  toastEl.textContent = msg;
  toastEl.className = "show" + (isErr ? " err" : "");
  setTimeout(() => (toastEl.className = ""), 2600);
}

function errText(e) {
  // CmdError serializes as { kind, detail }.
  if (e && e.kind) return `${e.kind}${e.detail ? ": " + e.detail : ""}`;
  return typeof e === "string" ? e : JSON.stringify(e);
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast(errText(e), true);
    throw e;
  }
}

function siteRow(s) {
  const el = document.createElement("div");
  el.className = "site";
  const status = (s.status || "stopped").toLowerCase();
  const running = status === "running";
  el.innerHTML = `
    <div>
      <div class="name">${s.name}<span class="pill ${status}">${status}</span></div>
      <div class="domain">${s.url}</div>
    </div>
    <div class="actions">
      <button data-act="${running ? "stop" : "start"}">${running ? "Stop" : "Start"}</button>
      <button data-act="admin">Admin</button>
      <button data-act="delete" class="danger">Delete</button>
    </div>`;
  el.querySelector('[data-act]').addEventListener("click", () => toggle(s));
  el.querySelector('[data-act="admin"]').addEventListener("click", () => toast(s.adminUrl));
  el.querySelector('[data-act="delete"]').addEventListener("click", () => remove(s));
  return el;
}

async function toggle(s) {
  const cmd = (s.status || "").toLowerCase() === "running" ? "stop_site" : "start_site";
  await call(cmd, { id: s.id });
  await refresh();
}

async function remove(s) {
  await call("delete_site", { id: s.id });
  await refresh();
}

async function refresh() {
  const sites = await call("list_sites", {});
  listEl.innerHTML = "";
  if (!sites.length) {
    listEl.innerHTML = '<div class="empty">No sites yet — create your first one.</div>';
    return;
  }
  sites.forEach((s) => listEl.appendChild(siteRow(s)));
}

document.getElementById("newBtn").addEventListener("click", () => form.classList.add("open"));
document.getElementById("cancelBtn").addEventListener("click", () => form.classList.remove("open"));

form.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const opts = {
    name: document.getElementById("f-name").value,
    phpVersion: document.getElementById("f-php").value || null,
    title: document.getElementById("f-title").value || document.getElementById("f-name").value,
    adminUser: document.getElementById("f-admin").value,
    adminPassword: document.getElementById("f-pass").value,
    adminEmail: document.getElementById("f-email").value,
  };
  await call("create_site", { opts });
  form.classList.remove("open");
  form.reset();
  toast("Site created");
  await refresh();
});

refresh();
