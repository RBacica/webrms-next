/* Promotions — paged, searchable list (both engines), item drill-down,
   effectiveness.

   2027-01-01 — the list is paged. Real data carries ~29k promo rules (~6 MB of
   JSON as one payload), which no browser table renders usefully, so the
   endpoint returns a page and the view searches inside it. The header counts
   come from the whole filtered set, never the current page, so "12 active"
   cannot appear for a page that happens to hold twelve rows.
   The effectiveness window is built from LOCAL dates: toISOString() is UTC and
   named the previous day during NZ mornings. */
"use strict";

const PAGE = 50;

export async function render(el, { API, SERVER }) {
  const branchQ = SERVER.branch ? `branch=${SERVER.branch}&` : "";
  const $ = (id) => el.querySelector(id.startsWith("#") ? id : "#" + id);

  let q = "";
  let offset = 0;

  el.innerHTML = `
  <div class="panel">
    <div class="stats-row">
      <div class="stat"><span class="stat-val" id="pr-n-active">—</span><span class="stat-lbl">Active</span></div>
      <div class="stat"><span class="stat-val" id="pr-n-inactive">—</span><span class="stat-lbl">Inactive</span></div>
      <div class="stat"><span class="stat-val" id="pr-n-total">—</span><span class="stat-lbl">Rules</span></div>
      <div class="stat"><span class="stat-val" id="pr-engine">—</span><span class="stat-lbl">Engine</span></div>
    </div>
    <div class="toolbar">
      <button id="pr-list" class="toggle-btn active">Promotions</button>
      <button id="pr-eff" class="toggle-btn">Effectiveness</button>
      <label for="pr-search">Search</label>
      <input id="pr-search" type="search" placeholder="description, UPC or rule id" style="min-width:240px">
      <span id="pr-count" class="muted"></span>
    </div>
    <div class="toolbar" id="pr-pager" style="display:none">
      <button id="pr-prev" class="secondary">‹ Prev</button>
      <button id="pr-next" class="secondary">Next ›</button>
      <span id="pr-range" class="muted"></span>
    </div>
    <div id="pr-msg" class="msg"></div>
  </div>
  <div id="pr-results" class="panel"><div class="placeholder"><h2>Loading…</h2></div></div>`;

  // ── list ────────────────────────────────────────────────────────────────
  let searchTimer = null;
  $("pr-search").oninput = () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      q = $("pr-search").value.trim();
      offset = 0;
      renderList();
    }, 250);
  };
  $("pr-prev").onclick = () => { offset = Math.max(0, offset - PAGE); renderList(); };
  $("pr-next").onclick = () => { offset += PAGE; renderList(); };

  async function renderList() {
    $("pr-pager").style.display = "";
    $("pr-results").innerHTML = `<div class="placeholder"><h2>Loading…</h2></div>`;
    let d;
    try {
      d = await API.get(`/api/promotions/list?${branchQ}q=${encodeURIComponent(q)}&limit=${PAGE}&offset=${offset}`);
    } catch (e) {
      $("pr-results").innerHTML = `<div class="placeholder"><h2>Could not load promotions</h2><p>${esc(e.message)}</p></div>`;
      return;
    }
    $("pr-n-active").textContent = d.active;
    $("pr-n-inactive").textContent = d.inactive;
    $("pr-n-total").textContent = d.total;
    $("pr-engine").textContent = d.engine;

    const shown = d.promotions.length;
    const from = shown ? offset + 1 : 0;
    const to = offset + shown;
    $("pr-count").textContent = d.total ? `${d.total} rule${d.total === 1 ? "" : "s"}${q ? " matching" : ""}` : "";
    $("pr-range").textContent = d.total ? `showing ${from}–${to} of ${d.total}` : "";
    $("pr-prev").disabled = offset <= 0;
    $("pr-next").disabled = !d.has_more;

    if (!shown) {
      $("pr-results").innerHTML = `<div class="placeholder"><h2>No promotions</h2><p>${q ? `Nothing matches “${esc(q)}”.` : "No rules for this branch."}</p></div>`;
      return;
    }
    $("pr-results").innerHTML = `<div class="table-wrap"><table><colgroup><col><col><col class="c-num"><col><col></colgroup>
      <thead><tr><th>Description</th><th>Scope</th><th class="num">Price</th><th>Window</th><th>Engine</th></tr></thead>
      <tbody>${d.promotions.map((p) => `<tr>
        <td><button class="pm-expand secondary" data-id="${esc(p.id)}" data-name="${esc(p.description || p.product)}" style="padding:1px 8px;font-size:11px">▸</button> ${esc(p.description || p.product)}<div class="muted">${esc(p.id)}${p.active ? "" : " · inactive"}</div></td>
        <td>${esc(p.scope)}</td><td class="num">${fmt$(p.price)}</td>
        <td>${esc(p.from_date || "")} → ${esc(p.to_date || "")}</td>
        <td class="muted">${esc(p.engine)}</td>
      </tr>`).join("")}</tbody></table></div>`;
    for (const btn of el.querySelectorAll(".pm-expand")) {
      btn.onclick = () => togglePromoItems(btn);
    }
  }

  async function togglePromoItems(btn) {
    const row = btn.closest("tr");
    const id = btn.dataset.id;
    const name = btn.dataset.name;
    const existing = row.nextElementSibling;
    const open = existing && existing.classList.contains("pm-items-row") && existing.dataset.id === id;
    if (open) {
      existing.remove();
      btn.textContent = "▸";
      return;
    }
    if (existing && existing.classList.contains("pm-items-row")) existing.remove();
    row.insertAdjacentHTML("afterend", `<tr class="pm-items-row" data-id="${esc(id)}">
      <td colspan="5" style="padding:0;background:var(--bg-input)">
        <div class="pm-items" data-id="${esc(id)}" style="padding:8px 14px 8px 38px;font-size:12px"><span class="muted">Loading items…</span></div>
      </td></tr>`);
    btn.textContent = "▾";
    const box = row.nextElementSibling.querySelector(".pm-items");
    try {
      const it = await API.get(`/api/promotions/items?id=${esc(id)}${SERVER.branch ? `&branch=${SERVER.branch}` : ""}`);
      let html = `<b>${name}</b> — ${it.items.length} items`;
      if (it.deal) html += `<p class="muted">${esc(it.deal.deal_type)}${it.deal.deal_price ? ` @ ${fmt$(it.deal.deal_price)}` : ""}${it.deal.discount_pct ? ` ${it.deal.discount_pct}% off` : ""}</p>`;
      html += `<div class="table-wrap"><table><colgroup><col><col class="c-num"><col class="c-num"><col class="c-num"></colgroup>
        <thead><tr><th>Item</th><th class="num">Avg cost</th><th class="num">Disc%</th><th class="num">GP%</th></tr></thead>
        <tbody>${it.items.map((i) => `<tr><td>${esc(i.description)}<div class="muted">${esc(i.upc)} · ${esc(i.cost_source)}</div></td>
          <td class="num">${fmt$(i.avg_cost)}</td><td class="num">${i.discount_pct === null ? "—" : i.discount_pct.toFixed(1) + "%"}</td>
          <td class="num">${i.gp_pct === null ? "—" : i.gp_pct.toFixed(1) + "%"}</td></tr>`).join("")}</tbody></table></div>`;
      box.innerHTML = html;
    } catch (e) { box.innerHTML = `<span class="bad">${esc(e.message)}</span>`; }
  }

  // ── effectiveness ───────────────────────────────────────────────────────
  $("pr-eff").onclick = async () => {
    $("pr-eff").classList.add("active"); $("pr-list").classList.remove("active");
    $("pr-pager").style.display = "none";
    $("pr-count").textContent = "";
    $("pr-search").disabled = true;
    const now = new Date();
    const to = iso(now);
    const from = iso(new Date(now.getTime() - 30 * 864e5));
    $("pr-results").innerHTML = `<div class="placeholder"><h2>Measuring…</h2></div>`;
    try {
      const r = await API.get(`/api/promotions/effectiveness?from=${from}&to=${to}${SERVER.branch ? `&branch=${SERVER.branch}` : ""}`);
      const rows = r.specials || [];
      const top = rows.slice(0, 100);
      $("pr-range").textContent = rows.length > top.length ? `showing 1–${top.length} of ${rows.length}` : `${rows.length} measured`;
      $("pr-results").innerHTML = top.length
        ? `<p class="muted">Promo units vs the same length of pre-promo baseline, ${from} → ${to}.</p>
          <div class="table-wrap"><table><colgroup><col><col class="c-num"><col class="c-num"><col class="c-num"><col class="c-num"></colgroup>
          <thead><tr><th>Promotion</th><th class="num">Promo units</th><th class="num">Base units</th><th class="num">Uplift</th><th class="num">Promo net</th></tr></thead>
          <tbody>${top.map((s) => `<tr><td>${esc(s.description || s.upc)}<div class="muted">${esc(s.upc)}</div></td>
            <td class="num">${s.promo_units}</td><td class="num">${s.base_units}</td>
            <td class="num">${s.uplift_units === null ? "—" : s.uplift_units.toFixed(2) + "×"}</td>
            <td class="num">${fmt$(s.promo_net)}</td></tr>`).join("")}</tbody></table></div>`
        : `<div class="placeholder"><h2>No measured promos</h2><p>Nothing in the last 30 days overlaps a promo window with sales on both sides.</p></div>`;
    } catch (e) { $("pr-msg").className = "msg error"; $("pr-msg").textContent = e.message; }
  };

  $("pr-list").onclick = () => {
    $("pr-list").classList.add("active"); $("pr-eff").classList.remove("active");
    $("pr-search").disabled = false;
    $("pr-msg").textContent = "";
    renderList();
  };

  await renderList();
}

function esc(s) { const d = document.createElement("div"); d.textContent = s == null ? "" : s; return d.innerHTML; }
function fmt$(v) { return "$" + (v || 0).toLocaleString(undefined, { maximumFractionDigits: 2 }); }
/* Local calendar date — toISOString() is UTC and names the previous day during
   NZ mornings, which shifts the effectiveness window back a day. */
function iso(d) {
  const p = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}
