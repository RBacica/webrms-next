/* WebRMS-Next SPA shell — hash router + api helper + status bar. */
"use strict";

const API = {
  async get(path) {
    const r = await fetch(path);
    if (!r.ok) throw new Error(`${r.status}: ${(await r.text()).slice(0, 300)}`);
    return r.json();
  },
  async send(method, path, body) {
    const r = await fetch(path, {
      method,
      headers: { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!r.ok) throw new Error(`${r.status}: ${(await r.text()).slice(0, 300)}`);
    return r.json();
  },
};

const VIEWS = ["overview", "reports", "items", "flagged", "ordering", "stocktake", "payables", "promotions", "incoming"];
const VIEW_LABELS = {
  overview: "Overview", reports: "Reports", items: "Items", flagged: "Flagged", ordering: "Ordering", stocktake: "Stocktake",
  payables: "Payables", promotions: "Promotions", incoming: "Incoming PO",
};
// Grouped navigation (Q5). Every view stays one click away; the grouping is
// what keeps eight sections readable in a rail.
const NAV_GROUPS = [
  { label: "Sales", views: ["overview", "reports"] },
  { label: "Stock", views: ["items", "flagged", "ordering", "stocktake", "incoming"] },
  { label: "Admin", views: ["payables", "promotions"] },
];

let SERVER = { mode: "standalone", branch: null, author: false };
let currentView = "overview";
// Bump APP_VER on every web/ deploy — it versions the dynamic view imports so
// a browser can never run a stale cached view module against new HTML.
const APP_VER = 33;

async function loadMeta() {
  try {
    const m = await API.get("/api/mode");
    SERVER.mode = m.mode;
    SERVER.author = !!m.author;
    SERVER.branch = m.branch_id;
    const badge = document.getElementById("mode-badge");
    badge.textContent = m.mode.toUpperCase();
    badge.className = "badge " + (m.mode === "bos" ? "bos" : m.mode === "remote-hos" ? "remote" : m.mode === "hos" ? "hos" : "unknown");
    document.getElementById("branch-info").textContent = m.branch_id ? `branch ${m.branch_id}` : "all branches";
    document.getElementById("db-status").textContent = "DB " + (m.db_ok ? "ok" : "DOWN");
    document.getElementById("db-status").className = m.db_ok ? "chip ok" : "chip bad";
  } catch (e) {
    document.getElementById("db-status").textContent = "DB unreachable";
    document.getElementById("db-status").className = "chip bad";
  }
  refreshSyncStatus();
}

// ── status bar ───────────────────────────────────────────────────────────────
// The pill has its own clock. It used to render only when a view was routed to, so
// "poll 3s ago" sat frozen at 3s until you clicked something, and a connector that
// died a minute after you loaded the page stayed green until a refresh. Two timers
// instead: the figure is aged locally every second (free, no request), and the
// health endpoint is re-read every 10 (a local SQLite read — the endpoint does not
// touch the till).
const HEALTH_POLL_MS = 10_000;
// The last reading, with the wall clock it was taken at: the age is recomputed from
// this each second rather than re-fetched each second.
let lastHealth = null;
let healthError = false;
let healthTimer = null;
let ageTimer = null;

function renderSyncStatus() {
  const el = document.getElementById("sync-status");
  if (!el) return;
  // The server-not-answering case wins over the aged reading: it is the more
  // important fact, and the 1s tick must not paint a stale age over it.
  if (healthError) {
    el.textContent = "sync: unreachable";
    el.className = "chip warn";
    return;
  }
  if (!lastHealth) {
    el.textContent = "sync: ?";
    el.className = "chip warn";
    return;
  }
  const h = lastHealth.data;
  let txt = h.connector === "ok" ? "connector ok"
    : h.connector === "error" ? "connector ERROR"
    : "connector off";
  // Freshness, aged locally so the seconds actually move between fetches.
  if (h.connector_age_secs !== null && h.connector_age_secs !== undefined && h.connector !== "disabled") {
    const a = Math.max(0, Math.round(h.connector_age_secs + (Date.now() - lastHealth.at) / 1000));
    const s = a < 90 ? `${a}s` : a < 5400 ? `${Math.round(a / 60)}m` : `${Math.round(a / 3600)}h`;
    txt += ` · poll ${s} ago`;
  }
  // replication lag (sync clients)
  if (h.replication && h.replication.role === "client") {
    const lag = h.replication.lag_minutes;
    if (lag === null) txt += ` · repl: never`;
    else if (lag < 1) txt += ` · repl <1m`;
    else if (lag < 60) txt += ` · repl ${lag}m`;
    else txt += ` · repl ${Math.round(lag / 60)}h`;
  }
  el.className = "chip " + (txt.includes("ERROR") ? "bad" : txt.includes("off") ? "warn" : "ok");
  el.textContent = txt;
  // fallback engagement gets its own chip rather than hiding in the text
  const fb = document.getElementById("fallback-status");
  if (fb) fb.hidden = !(h.fallback && h.fallback.engaged);
}

async function refreshSyncStatus() {
  try {
    lastHealth = { data: await API.get("/api/health"), at: Date.now() };
    healthError = false;
  } catch {
    // The dashboard's own server is not answering. Say so rather than ageing the
    // last reading as if it were current — but keep that reading, so the next
    // successful fetch restores the display without a reload.
    healthError = true;
  }
  renderSyncStatus();
}

/// Start the two timers. Idempotent — route() refreshes on every navigation, which
/// must not stack another pair of intervals each time.
function startStatusClock() {
  if (healthTimer) return;
  // The fetch is skipped while the tab is hidden — nobody is looking, and a browser
  // throttles background timers anyway. The re-render is *not* gated: it is a text
  // write, and leaving it running means the age is already correct the instant the
  // tab is looked at again rather than one tick behind.
  healthTimer = setInterval(() => { if (!document.hidden) refreshSyncStatus(); }, HEALTH_POLL_MS);
  ageTimer = setInterval(renderSyncStatus, 1000);
  // Coming back to the tab should show the truth immediately, not up to 10s old.
  document.addEventListener("visibilitychange", () => { if (!document.hidden) refreshSyncStatus(); });
}

function nav() {
  const rail = document.getElementById("rail");
  if (!rail) return;
  rail.innerHTML = "";
  for (const g of NAV_GROUPS) {
    const group = document.createElement("div");
    group.className = "rail-group";
    const h = document.createElement("h2");
    h.textContent = g.label;
    group.appendChild(h);
    for (const v of g.views) {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = VIEW_LABELS[v];
      const on = v === currentView;
      b.className = on ? "active" : "";
      if (on) b.setAttribute("aria-current", "page");
      b.onclick = () => { location.hash = v; };
      group.appendChild(b);
    }
    rail.appendChild(group);
  }
}

async function route() {
  const v = (location.hash || "#overview").slice(1);
  if (!VIEWS.includes(v)) { location.hash = "overview"; return; }
  currentView = v;
  nav();
  const el = document.getElementById("view");
  // Cleanup contract: views register their intervals on el._timers so a
  // navigation away never leaves a poller running (incoming.js was stacking
  // one 60s interval per visit).
  if (el._timers) { el._timers.forEach((t) => clearInterval(t)); el._timers = []; }
  if (el._cleanup) { try { el._cleanup(); } catch (e) { /* ignore */ } el._cleanup = null; }
  el.innerHTML = '<div class="placeholder"><h2>Loading…</h2></div>';
  try {
    const mod = await import(`./views/${v}.js?v=${APP_VER}`);
    await mod.render(el, { API, SERVER });
  } catch (e) {
    el.innerHTML = `<div class="placeholder"><h2>View error</h2><p class="bad">${e.message}</p><pre style="text-align:left;font-size:11px;color:var(--red)">${e.stack || ""}</pre></div>`;
  }
  refreshSyncStatus();
}

window.addEventListener("hashchange", route);
(async function boot() {
  // Theme first: the inline bootstrap in index.html has already set the
  // attribute, so this only wires the control (and keeps it in sync).
  try {
    const theme = await import(`./theme.js?v=${APP_VER}`);
    theme.mount(document.getElementById("theme-toggle"));
  } catch (e) {
    /* a theme failure must never stop the app from loading */
  }
  await loadMeta();
  route();
  startStatusClock();
})();
