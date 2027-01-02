/* Flagged items (Stock → Flagged) — what needs a look, and the evidence for it.
 *
 * Three kinds of question, each answerable from data we already hold:
 *   Cost vs receipt  the last goods-in disagrees with the item's set cost
 *   Duplicates       two or more UPCs that look like the same product
 *   Price review     the item's price no longer earns its keep
 *
 * Every flag is DERIVED — recomputed from receipts, items and sales on each read — so
 * fixing an item removes it from the list with nothing to clean up. The only thing
 * stored is the human decision the data cannot infer: "we looked, it is fine".
 *
 * Nothing here edits the POS. Fixing routes into the existing Items editor / clone /
 * ETL patch path, which is where the write rules already live.
 *
 * Money is labelled with its basis wherever it appears: the set cost is the POS's
 * figure, our cost is receipt-derived, and GP is on the GST-exclusive basis.
 */
"use strict";

import { autoRefresh, wireRefresh, stampNow } from "../live.js";

/// Hand-off key: a flagged row sends the item it is about to the Items view, which
/// reads it on arrival and pre-fills its search. The router only carries a view name,
/// so the item travels beside it rather than in the hash.
const ITEM_HANDOFF = "webrms.items.focus";

const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
const money = (v) => "$" + Number(v || 0).toLocaleString("en-NZ", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const num = (v) => Number(v || 0).toLocaleString("en-NZ", { maximumFractionDigits: 0 });
const pctf = (v) => Number(v || 0).toFixed(1) + "%";

// Decisions (plan L2/L3). The gap default is the wide one by choice, which is why the
// pack/unit filter below is on by default: at 5% most rows are unit conventions.
let kind = "cost";
let minPct = 0.05;
let minGp = 0.2;
let hideSets = true; // cost tab: hide pack/unit-shaped ratios
let dupRank = ""; // dup tab: rank filter
let author = false;
let lastData = { kind: null, rows: [] };

const tbl = (head, body) =>
  `<div class="table-wrap"><table><thead><tr>${head.map((h) => `<th>${h}</th>`).join("")}</tr></thead><tbody>${body}</tbody></table></div>`;
const empty = (msg) => `<div class="placeholder"><h2>Nothing to do here</h2><p class="muted">${esc(msg)}</p></div>`;

const GAPS = [
  ["0.05", "≥5% (all)"],
  ["0.10", "≥10%"],
  ["0.25", "≥25%"],
  ["1.00", "≥100% (blatant)"],
];
const GPS = [
  ["0.20", "under 20% GP"],
  ["0.15", "under 15% GP"],
  ["0.25", "under 25% GP"],
  ["0.30", "under 30% GP"],
];

export async function render(el, { API, SERVER }) {
  author = SERVER.author || SERVER.mode === "hos";
  el.innerHTML = `
  <div class="panel">
    <div class="toolbar" style="flex-wrap:wrap">
      <h3 style="margin:0">Flagged items</h3>
      <span class="muted">what needs a look, and why — recomputed each time, so an item you fix leaves the list by itself</span>
      <span style="flex:1"></span>
      <button id="fl-refresh" class="secondary" title="Re-fetch now">↻ Refresh</button>
      <span id="fl-updated" class="muted"></span>
    </div>
    <div class="stats-row" id="fl-stats"></div>
    <div class="toolbar" style="flex-wrap:wrap">
      <div class="btn-group">
        <button class="rp-btn" id="fl-t-cost">Cost vs receipt</button>
        <button class="rp-btn" id="fl-t-dup">Duplicates</button>
        <button class="rp-btn" id="fl-t-price">Price review</button>
      </div>
      <span id="fl-filters"></span>
    </div>
    <div id="fl-results" class="placeholder"><h2>Loading…</h2></div>
    <div id="fl-foot"></div>
  </div>`;

  const tabs = { "fl-t-cost": "cost", "fl-t-dup": "dup", "fl-t-price": "price" };
  for (const [id, k] of Object.entries(tabs)) {
    el.querySelector("#" + id).onclick = async () => {
      kind = k;
      await load();
    };
  }
  wireRefresh(el, "#fl-refresh", load);

  async function load() {
    for (const id of Object.keys(tabs)) {
      el.querySelector("#" + id).className = tabs[id] === kind ? "rp-btn active" : "rp-btn";
    }
    el.querySelector("#fl-filters").innerHTML = filtersFor();
    wireFilters();
    const res = el.querySelector("#fl-results");
    if (lastData.kind !== kind) res.innerHTML = '<div class="placeholder"><h2>Loading…</h2></div>';
    const q = new URLSearchParams({ kind, limit: "1000" });
    if (kind === "cost") q.set("min", String(minPct));
    if (kind === "price") q.set("min", String(minGp));
    try {
      const data = await API.get("/api/items/flags?" + q.toString());
      lastData = { kind, rows: data.rows || [] };
      res.innerHTML = bodyFor(data.rows || []);
      wireRows();
      el.querySelector("#fl-updated").textContent = stampNow();
    } catch (e) {
      res.innerHTML = `<div class="placeholder"><h2>Could not load the list</h2><p class="bad">${esc(e.message)}</p></div>`;
    }
    await footer();
  }

  // ── filters ────────────────────────────────────────────────────────────────
  function filtersFor() {
    if (kind === "cost") {
      return `<label class="muted">Gap</label>
        <select id="fl-min">${GAPS.map(([v, l]) => `<option value="${v}"${Number(v) === minPct ? " selected" : ""}>${l}</option>`).join("")}</select>
        <label class="chk"><input type="checkbox" id="fl-sets"${hideSets ? " checked" : ""}> hide pack/unit differences</label>`;
    }
    if (kind === "dup") {
      return `<label class="muted">Signal</label>
        <select id="fl-rank">
          <option value=""${dupRank === "" ? " selected" : ""}>All signals</option>
          <option value="high"${dupRank === "high" ? " selected" : ""}>Same product code (strongest)</option>
          <option value="medium"${dupRank === "medium" ? " selected" : ""}>Same description + supplier</option>
          <option value="low"${dupRank === "low" ? " selected" : ""}>Same description only</option>
        </select>`;
    }
    return `<label class="muted">Target</label>
      <select id="fl-gp">${GPS.map(([v, l]) => `<option value="${v}"${Number(v) === minGp ? " selected" : ""}>${l}</option>`).join("")}</select>`;
  }

  function wireFilters() {
    const set = (id, fn) => {
      const n = el.querySelector("#" + id);
      if (n) n.onchange = fn;
    };
    set("fl-min", () => {
      minPct = Number(el.querySelector("#fl-min").value);
      load();
    });
    set("fl-sets", () => {
      hideSets = el.querySelector("#fl-sets").checked;
      load();
    });
    set("fl-rank", () => {
      dupRank = el.querySelector("#fl-rank").value;
      load();
    });
    set("fl-gp", () => {
      minGp = Number(el.querySelector("#fl-gp").value);
      load();
    });
  }

  // ── the three bodies ───────────────────────────────────────────────────────
  function bodyFor(rows) {
    if (kind === "cost") return costBody(rows);
    if (kind === "dup") return dupBody(rows);
    return priceBody(rows);
  }

  function costBody(rows) {
    const packish = rows.filter((r) => r.pack_ratio_like);
    const shown = hideSets ? rows.filter((r) => !r.pack_ratio_like) : rows;
    if (!rows.length) return empty("No receipt cost disagrees with a set cost at this gap.");
    // The hidden count is stated, never silent: a real doubling error looks exactly
    // like a 2-pack by ratio (an early live example was a keying error), so the exact
    // number filtered out is on screen and one click from being shown.
    const note = packish.length
      ? `<div class="cost-basis">${num(packish.length)} of ${num(rows.length)} rows look like a pack or unit-of-measure difference (a whole-number multiple, e.g. a case cost against a unit cost) and are ${hideSets ? "hidden" : "shown"}. Those are usually a convention, not an error — but a real doubling error looks the same, so check them when the money is big.</div>`
      : "";
    const body = shown
      .map((r) => {
        const tags = [];
        if (r.corrected) tags.push('<span class="chip ok" title="An app_overrides correction already covers this line">corrected here</span>');
        if (r.pack_ratio_like) tags.push(`<span class="chip" title="${r.ratio}× the set cost">pack ${r.ratio}×</span>`);
        return `<tr>
          <td class="num">${esc(r.upc)}</td>
          <td>${esc(r.description)}</td>
          <td class="num">${money(r.set_cost)}</td>
          <td class="num">${money(r.receipt_cost)}</td>
          <td class="num${r.delta > 0 ? " bad" : ""}">${r.delta > 0 ? "+" : ""}${money(r.delta)}</td>
          <td class="num">${r.ratio}×</td>
          <td class="num">${num(r.quantity)}</td>
          <td class="num">${money(r.impact)}</td>
          <td class="muted">${esc(r.last_receipt)}${r.invoice_no ? " · inv " + esc(r.invoice_no) : ""}</td>
          <td>${tags.join(" ")}</td>
          <td class="num"><button class="secondary" data-fl="open" data-upc="${esc(r.upc)}">Open</button>${author ? ` <button class="secondary" data-fl="dismiss" data-key="${esc(r.upc)}">Dismiss</button>` : ""}</td>
        </tr>`;
      })
      .join("");
    const head = ["UPC", "Description", "Set cost", "Receipted", "Δ", "×", "Qty", "Impact", "Last receipt", "", ""];
    const shownNote =
      shown.length === rows.length
        ? `Showing all ${num(rows.length)}.`
        : `Showing ${num(shown.length)} of ${num(rows.length)}${rows.length >= 1000 ? " (capped — narrow the gap or open the API for the rest)" : ""}.`;
    return (
      note +
      tbl(head, body) +
      `<div class="cost-basis">Set cost is the POS's own figure for the item; Receipted is the most recent goods-in line; Impact is |Δ| × the quantity on that receipt — what the gap is worth on one delivery, not a total exposure. ${shownNote}</div>`
    );
  }

  function dupBody(groups) {
    const rows = dupRank ? groups.filter((g) => g.rank === dupRank) : groups;
    if (!groups.length) return empty("No likely duplicates in the catalogue.");
    if (!rows.length) return empty("No groups at that signal strength.");
    const rankLabel = { high: "same product code", medium: "same description + supplier", low: "same description only" };
    const body = rows
      .map((g) => {
        const head = `<tr><td colspan="12"><strong>${esc(rankLabel[g.rank] || g.rank)}</strong>
          <span class="muted"> · ${g.count} UPCs · key ${esc(g.key)}</span></td></tr>`;
        const items = g.items
          .map(
            (i) => `<tr>
            <td class="num">${esc(i.upc)}</td>
            <td>${esc(i.description)}</td>
            <td class="muted">${esc(i.supplier || "—")}</td>
            <td class="muted">${esc(i.dept || "—")}</td>
            <td class="num">${num(i.soh)}</td>
            <td class="num">${money(i.cost)}</td>
            <td class="num">${money(i.our_cost)}</td>
            <td class="num">${money(i.price1)}</td>
            <td class="muted">${esc(i.last_receipt || "—")}</td>
            <td class="muted">${esc(i.last_sale || "—")}</td>
            <td></td>
            <td class="num"><button class="secondary" data-fl="open" data-upc="${esc(i.upc)}">Open</button>${author ? ` <button class="secondary" data-fl="dismiss" data-key="${esc(g.key)}">Dismiss group</button>` : ""}</td>
          </tr>`
          )
          .join("");
        return head + items;
      })
      .join("");
    const head = ["UPC", "Description", "Supplier", "Dept", "SOH", "Set cost", "Our cost", "Price", "Last receipt", "Last sale", "", ""];
    return (
      tbl(head, body) +
      `<div class="cost-basis">Grouped by the strongest signal that links them: the same supplier product code is near-certain, the same description alone is a hint. SOH is stock on hand across branches, last sale is from the till history — those two are what tell you which UPC is live and which is the stray. Consolidation is done in Items (clone the keeper to the retired code, or retire the stray as OLD_&lt;new&gt;); this list only identifies the candidates.</div>`
    );
  }

  function priceBody(rows) {
    if (!rows.length) return empty("No item is under that GP target with sales in the last 30 days.");
    const body = rows
      .map((r) => {
        const target = r.dept_target == null ? null : Number(r.dept_target);
        const under = target != null && r.gp_pct < target;
        // "flat" rather than "0.0%": a single receipt in the window has nothing to
        // compare against, and printing a zero would read as "the cost is stable".
        const move =
          r.cost_move_pct == null
            ? '<span class="muted">—</span>'
            : Math.abs(r.cost_move_pct) < 0.01
              ? '<span class="muted" title="receipted once in the last 180 days, so there is nothing to compare">flat</span>'
              : `${r.cost_move_pct > 0 ? "+" : ""}${pctf(r.cost_move_pct)}`;
        const trend = r.rising_cost ? '<span class="chip">cost rising</span>' : "";
        return `<tr>
          <td class="num">${esc(r.upc)}</td>
          <td>${esc(r.description)}</td>
          <td class="muted">${esc(r.dept || "—")}</td>
          <td class="num">${money(r.price1)}</td>
          <td class="num">${money(r.our_cost)}</td>
          <td class="num${under ? " bad" : " warn"}">${pctf(r.gp_pct)}</td>
          <td class="num muted">${target == null ? "—" : pctf(target)}</td>
          <td class="num muted">${r.dept_median == null ? "—" : pctf(r.dept_median)}</td>
          <td class="num">${num(r.units_30d)}</td>
          <td class="num">${money(r.gp_30d)}</td>
          <td class="num">${move} ${trend}</td>
          <td class="num"><button class="secondary" data-fl="open" data-upc="${esc(r.upc)}">Open</button>${author ? ` <button class="secondary" data-fl="dismiss" data-key="${esc(r.upc)}">Dismiss</button>` : ""}</td>
        </tr>`;
      })
      .join("");
    const head = ["UPC", "Description", "Dept", "Price", "Our cost", "GP%", "Target", "Dept median", "Units 30d", "GP$ 30d", "Cost move 180d", ""];
    return (
      tbl(head, body) +
      `<div class="cost-basis">GP% is on the GST-EXCLUSIVE basis (the till's prices include GST; using the inclusive figure reads about ten points better than the truth). Our cost is the receipt-derived basis, not the POS's set cost. Target is the department's own margin from the POS, and Dept median is what the department actually achieves — a fixed threshold alone cannot tell you whether 18% is short for that shelf. GP$ 30d is 30 days of lost margin at this price and volume.</div>`
    );
  }

  // ── actions ────────────────────────────────────────────────────────────────
  function wireRows() {
    el.querySelectorAll("[data-fl=open]").forEach((b) => {
      b.onclick = () => {
        try {
          sessionStorage.setItem(ITEM_HANDOFF, b.dataset.upc);
        } catch (e) {
          /* private mode: the hand-off is a convenience, not a requirement */
        }
        location.hash = "#items";
      };
    });
    el.querySelectorAll("[data-fl=dismiss]").forEach((b) => {
      b.onclick = async () => {
        // No modal prompt: it blocks the page (and any automation) for a note that is
        // optional anyway. Who and when are recorded from the session; the API accepts
        // a note for callers that have one.
        b.disabled = true;
        const note = kind === "dup" ? "consolidation reviewed" : null;
        try {
          await API.send("POST", "/api/items/flags/dismiss", { kind, key: b.dataset.key, note });
          await load();
        } catch (e) {
          b.disabled = false;
          alert("Could not dismiss: " + e.message);
        }
      };
    });
  }

  async function footer() {
    const host = el.querySelector("#fl-foot");
    try {
      const dismissed = await API.get(`/api/items/flags/dismissed?kind=${kind}`);
      if (!dismissed.length) {
        host.innerHTML = "";
        return;
      }
      host.innerHTML = `<div class="cost-basis">Dismissed (${dismissed.length}): ${dismissed
        .map(
          (d) =>
            `${esc(d.key)}<span class="muted"> ${esc(d.note || "")}${d.by ? " · " + esc(d.by) : ""}${d.active ? "" : " · snooze expired"}</span>${
              author ? ` <button class="secondary" data-fl="undismiss" data-key="${esc(d.key)}">Restore</button>` : ""
            }`
        )
        .join(" · ")}</div>`;
      host.querySelectorAll("[data-fl=undismiss]").forEach((b) => {
        b.onclick = async () => {
          await API.send("POST", "/api/items/flags/undismiss", { kind, key: b.dataset.key });
          await load();
        };
      });
    } catch (e) {
      host.innerHTML = "";
    }
  }

  // ── the headline counts ────────────────────────────────────────────────────
  async function stats() {
    const host = el.querySelector("#fl-stats");
    try {
      const s = await API.get("/api/items/flags/summary");
      host.innerHTML = `
        <div class="stat"><span class="stat-lbl">Cost mismatches</span><span class="stat-val">${num(s.cost.count)}</span><span class="muted">${money(s.cost.impact)} flagged</span></div>
        <div class="stat"><span class="stat-lbl">Duplicate groups</span><span class="stat-val">${num(s.dup.count)}</span><span class="muted">${num(s.dup.items)} UPCs, ${num(s.dup.high)} by product code</span></div>
        <div class="stat"><span class="stat-lbl">Price review</span><span class="stat-val">${num(s.price.count)}</span><span class="muted">${money(s.price.gp_30d)} of 30-day GP</span></div>`;
    } catch (e) {
      host.innerHTML = `<span class="muted">counts unavailable</span>`;
    }
  }

  await stats();
  await load();
  // The worklist is read-only, so it keeps itself current on the connector's cadence.
  // It also refreshes the counts, so an item dismissed in another tab disappears here.
  autoRefresh(el, async () => {
    await stats();
    await load();
  });
}
