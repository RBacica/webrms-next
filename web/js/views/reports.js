// Sales / operations reports. "Store Ranking" is the branch league table
// (today · week · month · custom); the rest are the ported WebRMS pages:
// Daily Sales · Dept & Product · Stock Valuation · Stocktake & Shrink ·
// GRN ↔ AP · Payment Mix · Hourly Curve · Promo Effectiveness.
// All read-only, date/branch aware.
"use strict";

import { costBasisLine, salesCostNote } from "../cost-basis.js";
import { autoRefresh, wireRefresh, stampNow } from "../live.js";

const REPORTS = [
  { id: "ranking", label: "Store Ranking" },
  { id: "daily", label: "Daily Sales" },
  { id: "depts", label: "Dept & Product" },
  { id: "stock", label: "Stock Valuation" },
  { id: "stocktakes", label: "Stocktake & Shrink" },
  { id: "receipts", label: "GRN ↔ AP" },
  { id: "payments", label: "Payment Mix" },
  { id: "hourly", label: "Hourly Curve" },
  { id: "promo", label: "Promo Effectiveness" },
];

export async function render(el, { API, SERVER }) {
  const now = new Date();
  const to = iso(now);
  const from = iso(new Date(now.getFullYear(), now.getMonth() - 1, 1));
  el.innerHTML = `
  <div class="panel">
    <div class="toolbar">
      <label>From</label><input type="date" id="rp-from" value="${from}">
      <label>To</label><input type="date" id="rp-to" value="${to}">
      ${SERVER.author || SERVER.mode === "hos" ? `<select id="rp-branch">${branchOpts(SERVER)}</select>` : ""}
      <select id="rp-dept-filter" style="display:none"><option value="">All departments</option></select>
      <div class="btn-group" id="rp-tabs">
        ${REPORTS.map((r, i) => `<button data-rp="${r.id}" class="${i === 0 ? "active" : "secondary"}">${r.label}</button>`).join("")}
      </div>
      <button id="rp-csv" class="secondary">CSV</button>
      <button id="rp-refresh" class="secondary" title="Re-fetch with the current branch and dates">↻ Refresh</button>
      <span id="rp-updated" class="muted"></span>
    </div>
    <div id="rp-msg" class="msg"></div>
  </div>
  <div id="rp-results" class="panel"><div class="placeholder"><h2>Choose a report</h2></div></div>`;

  const $ = (id) => el.querySelector(id.startsWith("#") ? id : "#" + id);
  let current = "ranking";
  let lastData = null;
  // Store-ranking state survives re-renders of #rp-results.
  let rankPeriod = "week"; // today | week | month | custom
  // Which column the league table ranks by — see SORTS in runRanking. Defaults to
  // GP $: the headline figure anyone reads first ("Gross $" in the top stat) is for
  // the group, and per store the useful question is what each one actually earned.
  let rankSort = "gp_amt";

  const branchQ = () => {
    const b = $("rp-branch")?.value;
    return b && b !== "ALL" ? `&branch=${b}` : "";
  };
  const deptQ = () => {
    const d = $("rp-dept-filter")?.value;
    return d ? `&dept=${d}` : "";
  };

  // load dept filter options (shown only on the Dept & Product tab)
  API.get("/api/reports/departments")
    .then((list) => {
      const sel = $("rp-dept-filter");
      if (!sel) return;
      (list || []).forEach((d) => {
        const o = document.createElement("option");
        o.value = d.id;
        o.textContent = d.name;
        sel.appendChild(o);
      });
    })
    .catch(() => { /* filter is optional */ });

  // Branch focus: populate for a group install and re-run the report on change,
  // so picking a branch is not a dead control.
  const rpBranch = $("rp-branch");
  if (rpBranch) {
    if (!SERVER.branch) {
      API.get("/api/branches")
        .then((r) => {
          for (const b of r.branches || []) {
            if (b.is_ho) continue;
            const o = document.createElement("option");
            o.value = b.id;
            o.textContent = b.name;
            rpBranch.appendChild(o);
          }
        })
        .catch(() => { /* selector stays at All branches */ });
    }
    rpBranch.onchange = () => run();
  }

  function showDeptFilter(show) {
    const sel = $("rp-dept-filter");
    if (sel) sel.style.display = show ? "" : "none";
  }

  async function run() {
    const f = $("#rp-from").value, t = $("#rp-to").value;
    $("#rp-msg").textContent = "";
    const res = $("#rp-results");
    res.innerHTML = '<div class="placeholder"><h2>Loading…</h2></div>';
    try {
      switch (current) {
        case "ranking": {
          await runRanking(res);
          break;
        }
        case "daily": {
          const d = await API.get(`/api/reports/daily?from=${f}&to=${t}${branchQ()}`);
          lastData = { head: ["Date", "Txns", "Gross", "Cost", "Net"], rows: d.daily.map((r) => [r.date, r.txns, `$${r.gross_total}`, `$${r.cost}`, `$${r.net}`]) };
          res.innerHTML = tbl(["Date", "Txns", "Gross (excl)", "Cost", "Net"],
            d.daily.map((r) => `<tr><td>${esc(r.date)}</td><td class="num">${r.txns}</td><td class="num">${fmt$(r.gross_total)}</td><td class="num">${fmt$(r.cost)}</td><td class="num">${fmt$(r.net)}</td></tr>`).join("") +
            `<tr class="ov-total-row"><td>${d.totals.date}</td><td class="num">${d.totals.txns}</td><td class="num">${fmt$(d.totals.gross_total)}</td><td class="num">${fmt$(d.totals.cost)}</td><td class="num">${fmt$(d.totals.net)}</td></tr>`)
            + salesCostNote(d.totals.cost, d.totals.cost_till);
          break;
        }
        case "depts": {
          showDeptFilter(true);
          const d = await API.get(`/api/reports/depts?from=${f}&to=${t}${branchQ()}${deptQ()}`);
          lastData = null;
          const deptCost = d.reduce((a, x) => a + (x.cost || 0), 0);
          const deptTill = d.reduce((a, x) => a + (x.cost_till || 0), 0);
          res.innerHTML = salesCostNote(deptCost, deptTill) + (d.map((dept) => `
            <div class="panel" style="margin-bottom:10px">
              <h3>${esc(dept.dept_name)} <span class="muted">· target ${dept.target_margin}% · ${fmt$(dept.net)} net / ${fmt$(dept.cost)} cost</span></h3>
              <div class="table-wrap"><table>
                <thead><tr><th>Product</th><th class="num">Units</th><th class="num">Net</th><th class="num">Margin</th></tr></thead>
                <tbody>${dept.products.slice(0, 50).map((p) => `<tr>
                  <td>${esc(p.name)}<div class="muted">${esc(p.upc)}</div></td>
                  <td class="num">${p.units}</td><td class="num">${fmt$(p.net)}</td><td class="num">${fmt$(p.margin_amt)}</td>
                </tr>`).join("")}</tbody></table></div>
            </div>`).join("") || '<div class="placeholder"><h2>No sales in range</h2></div>');
          break;
        }
        case "stock": {
          const d = await API.get(`/api/reports/stock${branchQ()}`);
          // The figure below is our receipt-derived cost, not the POS master.
          // Label it — an unlabelled basis is how the original confusion started.
          const basis = await costBasisLine(API);
          const flat = [];
          d.forEach((dept) => dept.products.forEach((p) => flat.push([p.upc, p.name, dept.dept_name, p.on_hand, `$${p.retail_value}`, `$${p.cost_value}`, p.units_30])));
          lastData = { head: ["UPC", "Product", "Dept", "OnHand", "Retail", "Cost", "30d units"], rows: flat };
          const agg = (fn) => d.map(fn).reduce((a, b) => a + b, 0);
          res.innerHTML = `
            <div class="stats-row">
              <div class="stat"><span class="stat-val">${fmt$(agg((x) => x.retail_value))}</span><span class="stat-lbl">Retail value</span></div>
              <div class="stat"><span class="stat-val">${fmt$(agg((x) => x.cost_value))}</span><span class="stat-lbl">Cost value</span></div>
              <div class="stat"><span class="stat-val">${fmt$(agg((x) => x.gp_value))}</span><span class="stat-lbl">GP</span></div>
              <div class="stat"><span class="stat-val">${agg((x) => x.units)}</span><span class="stat-lbl">Units on hand</span></div>
            </div>
            ${basis}
            ${d.map((dept) => `<div class="panel" style="margin-bottom:8px">
              <h4>${esc(dept.dept_name)} <span class="muted">· ${dept.items} items · retail ${fmt$(dept.retail_value)} · cost ${fmt$(dept.cost_value)}</span></h4>
              <div class="table-wrap"><table><thead><tr><th>UPC</th><th>Product</th><th class="num">OnHand</th><th class="num">Retail $</th><th class="num">Cost $</th><th class="num">30d units</th></tr></thead>
              <tbody>${dept.products.map((p) => `<tr><td class="muted">${esc(p.upc)}</td><td>${esc(p.name)}</td><td class="num">${p.on_hand}</td><td class="num">${fmt$(p.retail_value)}</td><td class="num">${fmt$(p.cost_value)}</td><td class="num">${p.units_30}</td></tr>`).join("")}
              </tbody></table></div></div>`).join("")}`;
          break;
        }
        case "stocktakes": {
          const d = await API.get("/api/reports/stocktakes");
          lastData = { head: ["Started", "Branch", "Status", "Lines", "Shrink $", "Overage $", "Count file"], rows: d.map((r) => [r.started_at, r.branch_id ?? "", r.status, r.lines.length, `$${r.shrink_total}`, `$${r.overage_total}`, r.count_file ?? ""]) };
          const totalShrink = d.reduce((a, r) => a + (r.shrink_total || 0), 0);
          const totalOverage = d.reduce((a, r) => a + (r.overage_total || 0), 0);
          res.innerHTML = d.length
            ? `
            <div class="stats-row">
              <div class="stat"><span class="stat-val bad">${fmt$(totalShrink)}</span><span class="stat-lbl">total shrink $</span></div>
              <div class="stat"><span class="stat-val ok">${fmt$(totalOverage)}</span><span class="stat-lbl">total overage $</span></div>
            </div>
            ${d.map((r) => `
              <div class="panel" style="margin-bottom:8px">
                <h4>${esc(r.started_at)} <span class="muted">· branch ${r.branch_id ?? "—"} · ${r.lines.length} lines</span>
                  <span class="muted">shrink ${fmt$(r.shrink_total)}</span> <span class="muted">overage ${fmt$(r.overage_total)}</span></h4>
                <details><summary class="muted">Show lines (${r.lines.length})</summary>
                <div class="table-wrap"><table><thead><tr><th>UPC</th><th>Product</th><th class="num">SOH</th><th class="num">Counted</th><th class="num">Var units</th><th class="num">Unit $</th><th class="num">Var $</th></tr></thead>
                <tbody>${r.lines.map((l) => `<tr>
                  <td class="muted">${esc(l.upc)}</td><td>${esc(l.description || "")}</td>
                  <td class="num">${l.stock_on_hand}</td><td class="num">${l.counted}</td>
                  <td class="num">${l.variance_units}</td><td class="num">${l.unit_cost ?? "—"}</td>
                  <td class="num">${fmt$(l.variance_cost)}</td></tr>`).join("")}</tbody></table></div>
                </details>
              </div>`).join("")}`
            : '<div class="placeholder"><h2>No stocktake exports yet — export one from Stocktake</h2></div>';
          break;
        }
        case "receipts": {
          const d = await API.get(`/api/reports/receipts?from=${f}&to=${t}${branchQ()}`);
          lastData = { head: ["Supplier", "Goods-in", "Returns", "Net GRN", "AP invoiced", "Variance"], rows: d.map((r) => [r.supplier_code, `$${r.goods_in}`, `$${r.returns}`, `$${r.net_grn}`, `$${r.ap_invoiced}`, `$${r.variance}`]) };
          const withVal = d.filter((r) => r.goods_in || r.returns || r.ap_invoiced);
          res.innerHTML = withVal.length
            ? tbl(["Supplier", "Goods-in", "Returns", "Net GRN", "AP invoiced", "Variance"], withVal.map((r) => `<tr>
                <td>${esc(r.supplier_code)} <span class="muted">${esc(r.supplier_name)}</span></td>
                <td class="num">${fmt$(r.goods_in)}</td><td class="num">${fmt$(r.returns)}</td><td class="num">${fmt$(r.net_grn)}</td>
                <td class="num">${fmt$(r.ap_invoiced)}</td><td class="num">${fmt$(r.variance)}</td></tr>`).join(""))
            : '<div class="placeholder"><h2>No receipts or AP in range</h2></div>';
          break;
        }
        case "payments": {
          const d = await API.get(`/api/reports/payments?from=${f}&to=${t}${branchQ()}`);
          lastData = { head: ["Media", "Txns", "Value", "Fees", "Change"], rows: d.map((r) => [r.media, r.txns, `$${r.value}`, `$${r.fees}`, `$${r.change_amt}`]) };
          const total = d.reduce((a, r) => a + (r.value || 0), 0);
          res.innerHTML = d.length
            ? `<div class="stats-row"><div class="stat"><span class="stat-val">${fmt$(total)}</span><span class="stat-lbl">total takings</span></div></div>` +
              tbl(["Media", "Txns", "Value", "Fees", "Change"], d.map((r) => `<tr>
                <td>${esc(r.media) || "—"}</td><td class="num">${r.txns}</td>
                <td class="num">${fmt$(r.value)}</td><td class="num">${fmt$(r.fees)}</td><td class="num">${fmt$(r.change_amt)}</td></tr>`).join(""))
            : '<div class="placeholder"><h2>No payment data in range — connector pulls TransPayments daily</h2></div>';
          break;
        }
        case "hourly": {
          const d = await API.get(`/api/reports/hourly?from=${f}&to=${t}${branchQ()}`);
          lastData = { head: ["Hour", "Txns", "Net", "Stations"], rows: d.map((r) => [r.hour, r.txns, `$${r.net}`, r.stations]) };
          const max = d.reduce((a, r) => Math.max(a, r.txns || 0), 0);
          res.innerHTML = d.length
            ? tbl(["Hour", "Txns", "Net", "Stations", "Curve"], d.map((r) => {
                const w = max ? Math.round((r.txns / max) * 100) : 0;
                return `<tr><td class="num">${String(r.hour).padStart(2, "0")}:00</td>
                  <td class="num">${r.txns}</td><td class="num">${fmt$(r.net)}</td><td class="num">${r.stations}</td>
                  <td><div style="background:var(--accent);height:10px;width:${w}%;border-radius:5px"></div></td></tr>`;
              }).join(""))
            : '<div class="placeholder"><h2>No hourly data in range — connector pulls TransHeaders daily</h2></div>';
          break;
        }
        case "promo": {
          const d = await API.get(`/api/promotions/effectiveness?from=${f}&to=${t}${branchQ()}`);
          lastData = null;
          res.innerHTML = d && d.length
            ? tbl(["Promo", "Kind", "Sales", "Promo units", "Total units", "Uplift"], d.slice(0, 100).map((p) => `<tr>
                <td>${esc(p.description || p.id || "")}</td><td>${esc(p.kind || "")}</td>
                <td class="num">${fmt$(p.sales ?? p.revenue ?? 0)}</td><td class="num">${p.promo_units ?? p.units ?? 0}</td>
                <td class="num">${p.total_units ?? p.units ?? 0}</td><td class="num">${p.uplift_pct != null ? p.uplift_pct.toFixed(1) + "%" : "—"}</td></tr>`).join(""))
            : '<div class="placeholder"><h2>No promo data in range</h2></div>';
          break;
        }
      }
    } catch (e) { $("#rp-msg").className = "msg error"; $("#rp-msg").textContent = e.message; return; }
    // When this view last read the server. Not the same claim as how old the data
    // is — the status pill carries that — and saying which one it is is the point.
    const stamp = $("#rp-updated");
    if (stamp) stamp.textContent = stampNow();
  }

  // ── Store ranking — branch league table ────────────────────────────────────
  // Windows are inclusive; the comparison window is sent explicitly so "Today"
  // can compare against the same weekday last week (D7 in the plan).
  const PERIODS = [["today", "Today"], ["week", "This Week"], ["month", "This Month"], ["custom", "Custom"]];

  async function runRanking(res) {
    const w = periodWindow(rankPeriod, new Date(), $("#rp-from").value, $("#rp-to").value);
    if (rankPeriod !== "custom") {
      $("#rp-from").value = w.from;
      $("#rp-to").value = w.to;
    }
    // The branch filter has to reach this call too: it was the one report in
    // this view that ignored the selector, so choosing a branch re-rendered the
    // same nine stores (the endpoint filters correctly — it was simply never
    // asked with a branch).
    const d = await API.get(
      `/api/reports/branch-ranking?from=${w.from}&to=${w.to}&compare_from=${w.cf}&compare_to=${w.ct}${branchQ()}`);
    const rows = (d.branches || []).slice();
    // The columns "Rank by" offers. `dir` states which end is interesting rather
    // than assuming: a league table reads biggest-first, but the worth of a change
    // is a judgement, not a convention. `missing` is where a blank cell sorts — a
    // store with no trading has no GP% or average sale, and an empty cell must not
    // lead a descending column by being empty.
    const SORTS = {
      gross: { get: (r) => r.gross_total || 0, dir: -1, missing: 0 },
      gp_amt: { get: (r) => r.gp_amt || 0, dir: -1, missing: 0 },
      gp_pct: { get: (r) => r.gp_pct, dir: -1, missing: -1e9 },
      txns: { get: (r) => r.txns, dir: -1, missing: -1e9 },
      avg_sale: { get: (r) => r.avg_sale, dir: -1, missing: -1e9 },
      units: { get: (r) => r.units || 0, dir: -1, missing: 0 },
      change: { get: (r) => r.change_pct, dir: -1, missing: -1e9 },
    };
    const sort = SORTS[rankSort] || SORTS.gp_amt;
    rows.sort((x, y) => {
      const a = sort.get(x) ?? sort.missing;
      const b = sort.get(y) ?? sort.missing;
      return (a - b) * sort.dir || x.branch_id - y.branch_id;
    });
    const max = Math.max(1, ...rows.map((r) => r.gross_total || 0));
    const best = rows.reduce((a, r) => (r.change_pct != null && (!a || r.change_pct > a.change_pct) ? r : a), null);

    lastData = {
      title: "branch-ranking",
      head: ["Rank", "Branch", "Store", "Gross", "GpAmt", "GpPct", "Txns", "AvgSale", "Units", "ChangePct", "LastSale"],
      rows: rows.map((r, i) => [i + 1, r.branch_id, r.name, r.gross_total, r.gp_amt ?? "", r.gp_pct ?? "", r.txns ?? "", r.avg_sale ?? "", r.units, r.change_pct ?? "", r.last_sale_date ?? ""]),
    };

    // The best in each column, for the green highlight. A reading aid, not a verdict:
    // ties all share it, a blank cell is never a winner, and a column whose best is
    // zero gets nothing — the head-office row has no sales and must not take a column
    // by being empty. The match is on the same rounded figures the cells display.
    const BEST = [
      ["gross", (r) => r.gross_total],
      ["gp_amt", (r) => r.gp_amt],
      ["gp_pct", (r) => r.gp_pct],
      ["txns", (r) => r.txns],
      ["avg_sale", (r) => r.avg_sale],
      ["units", (r) => r.units],
    ];
    const maxima = {};
    for (const [k, get] of BEST) {
      const vals = rows.map(get).filter((v) => typeof v === "number" && isFinite(v) && v > 0);
      maxima[k] = vals.length ? Math.max(...vals) : null;
    }
    const bestCell = (k, v) =>
      maxima[k] != null && typeof v === "number" && Math.abs(v - maxima[k]) < 1e-9 ? " cell-best" : "";

    const table = rows.length
      ? tbl(["#", "Store", "Gross $", "GP $", "GP%", "Sales", "Avg sale", "Units", "vs prev", "Last sale"],
        rows.map((r, i) => {
          const bar = Math.round((r.gross_total || 0) / max * 100);
          const chg = r.change_pct == null
            ? '<span class="muted">—</span>'
            : `<span class="${r.change_pct >= 0 ? "ok" : "bad"}">${r.change_pct > 0 ? "+" : ""}${r.change_pct.toFixed(1)}%</span>`;
          const stale = r.last_sale_date && w.to && r.last_sale_date < w.to;
          // One box for every row so the column lines up; the top three get a ring
          // (1st green, 2nd/3rd blue). The placing is the number, not the colour.
          const rankCell = `<span class="rank-num${i < 3 ? ` rank-${i + 1}` : ""}">${i + 1}</span>`;
          return `<tr>
            <td class="num">${rankCell}</td>
            <td>${esc(r.name)}<div class="muted">${esc(r.short_name || "")} · branch ${r.branch_id}</div></td>
            <td class="num${bestCell("gross", r.gross_total)}">${fmt$(r.gross_total)}<div style="background:var(--accent);height:3px;width:${bar}%;border-radius:2px;margin-top:3px"></div></td>
            <td class="num${bestCell("gp_amt", r.gp_amt)}">${fmt$(r.gp_amt)}</td>
            <td class="num${bestCell("gp_pct", r.gp_pct)}">${r.gp_pct == null ? "—" : r.gp_pct.toFixed(1) + "%"}</td>
            <td class="num${bestCell("txns", r.txns)}">${r.txns == null ? '<span class="muted">—</span>' : r.txns}</td>
            <td class="num${bestCell("avg_sale", r.avg_sale)}">${r.avg_sale == null ? '<span class="muted">—</span>' : fmt$(r.avg_sale)}</td>
            <td class="num${bestCell("units", r.units)}">${r.units}</td>
            <td class="num">${chg}</td>
            <td class="num${stale ? " bad" : ""}">${r.last_sale_date ? longDate(r.last_sale_date) : "never"}</td>
          </tr>`;
        }).join(""))
      : '<div class="placeholder"><h2>No sales in this window</h2><p class="muted">Try another period, or check the connector status in the status bar.</p></div>';

    res.innerHTML = `
      <div class="toolbar" style="border:none;padding:0 0 10px 0">
        <div class="btn-group" id="rank-period">
          ${PERIODS.map(([id, label]) => `<button data-period="${id}" class="${id === rankPeriod ? "active" : "secondary"}">${label}</button>`).join("")}
        </div>
        <span class="muted">${rangeLabel(w)}</span>
        <span style="flex:1"></span>
        <label class="muted">Rank by</label>
        <select id="rank-sort">
          ${[["gross", "Gross $"], ["gp_amt", "GP $"], ["gp_pct", "GP%"], ["txns", "Sales"],
             ["avg_sale", "Avg sale"], ["units", "Units"], ["change", "vs prev"]]
            .map(([v, label]) =>
              `<option value="${v}"${rankSort === v ? " selected" : ""}>${label}</option>`).join("")}
        </select>
      </div>
      <div class="stats-row">
        <div class="stat"><span class="stat-val">${fmt$(d.total_gross)}</span><span class="stat-lbl">total gross</span></div>
        <div class="stat"><span class="stat-val">${rows.length}</span><span class="stat-lbl">stores</span></div>
        <div class="stat"><span class="stat-val">${best ? esc(best.short_name || best.name) : "—"}</span>
          <span class="stat-lbl">best change${best && best.change_pct != null ? ` ${best.change_pct > 0 ? "+" : ""}${best.change_pct.toFixed(1)}%` : ""}</span></div>
      </div>
      ${SERVER.mode === "bos" ? '<div class="muted" style="padding:4px 2px">Branch install — only the stores this install holds data for are listed.</div>' : ""}
      ${table}
      ${salesCostNote(
        rows.reduce((a, r) => a + (r.cost || 0), 0),
        rows.reduce((a, r) => a + (r.cost_till || 0), 0)
      )}`;

    for (const b of res.querySelectorAll("[data-period]")) {
      b.onclick = () => { rankPeriod = b.dataset.period; run(); };
    }
    const sortSel = res.querySelector("#rank-sort");
    if (sortSel) sortSel.onchange = () => { rankSort = sortSel.value; run(); };
  }

  function rangeLabel(w) {
    const today = iso(new Date());
    const span = w.from === w.to ? longDate(w.from) : `${longDate(w.from)} → ${longDate(w.to)}`;
    const cmp = w.cf === w.ct ? longDate(w.cf) : `${longDate(w.cf)} → ${longDate(w.ct)}`;
    const asOf = w.to === today ? ` · as of ${new Date().toTimeString().slice(0, 5)}` : "";
    return `${span}${asOf} · ${w.note} (${cmp})`;
  }

  for (const b of el.querySelectorAll("[data-rp]")) {
    b.onclick = () => {
      el.querySelectorAll("[data-rp]").forEach((x) => x.classList.toggle("active", x === b));
      current = b.dataset.rp;
      showDeptFilter(current === "depts");
      run();
    };
  }
  $("rp-csv").onclick = () => {
    if (!lastData) return;
    const lines = [lastData.head.join(","), ...lastData.rows.map((r) => r.map((c) => String(c).replace(/,/g, " ")).join(","))];
    download("report.csv", lines.join("\n"));
  };
  for (const id of ["rp-from", "rp-to"]) {
    $(id).onchange = () => {
      // typing a range on the ranking tab means the user wants Custom
      if (current === "ranking") rankPeriod = "custom";
      run();
    };
  }
  $("rp-branch") && ($("rp-branch").onchange = run);
  $("rp-dept-filter") && ($("rp-dept-filter").onchange = run);
  // The toolbar is built once here and only #rp-results is replaced afterwards, so
  // this button keeps its handler — unlike the Overview's, which is rebuilt each draw.
  wireRefresh(el, "#rp-refresh", run);

  run();
  // Reports and the Overview re-read on the connector's cadence; the interactive
  // views (ordering, payables, stocktake) deliberately do not — a redraw would
  // clobber a form with work in progress.
  autoRefresh(el, run);
}

function tbl(head, body) {
  return `<div class="table-wrap"><table><thead><tr>${head.map((h) => `<th>${h}</th>`).join("")}</tr></thead><tbody>${body}</tbody></table></div>`;
}
/* Branch focus. A group install gets every branch appended from
   /api/branches (which had no caller anywhere in the UI before); a branch
   install only holds its own data, so it gets one fixed option. The values are
   explicit — the previous single option had no value attribute and only worked
   because a valueless option's value falls back to its text. */
function branchOpts(server) {
  if (server.branch) return `<option value="${server.branch}">Branch ${server.branch}</option>`;
  return `<option value="ALL">All branches</option>`;
}
// Local calendar date (YYYY-MM-DD). toISOString() is UTC and would name
// yesterday for any NZ evening, which breaks every date default in this view.
export function iso(d) {
  const p = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}
function parseDate(s) {
  const [y, m, d] = s.split("-").map(Number);
  return new Date(y, (m || 1) - 1, d || 1);
}
function addDays(d, n) {
  const d2 = new Date(d.getFullYear(), d.getMonth(), d.getDate());
  d2.setDate(d2.getDate() + n);
  return d2;
}

/// Resolve a ranking period to an inclusive [from, to] plus the comparison
/// window. Pure (takes `now`), so `node --test` can pin the clock.
/// Today → same weekday last week; Week → last week; Month → same day-span last
/// month; Custom → the equal-length window immediately before the typed range
/// (identical arithmetic to `db::previous_window` on the server).
export function periodWindow(period, now = new Date(), customFrom, customTo) {
  const t = iso(now);
  if (period === "today") {
    const lw = iso(addDays(now, -7));
    return { from: t, to: t, cf: lw, ct: lw, note: "vs same day last week" };
  }
  if (period === "week") {
    const dow = (now.getDay() + 6) % 7; // Mon = 0, matches the Rust overview()
    const mon = addDays(now, -dow);
    // like-for-like: Mon..today vs Mon..the same weekday last week. Comparing a
    // partial week with a full one would print a fake drop every Monday.
    return {
      from: iso(mon), to: t,
      cf: iso(addDays(mon, -7)), ct: iso(addDays(now, -7)),
      note: "vs same days last week",
    };
  }
  if (period === "month") {
    const first = new Date(now.getFullYear(), now.getMonth(), 1);
    const prevFirst = new Date(now.getFullYear(), now.getMonth() - 1, 1);
    const prevLastDay = new Date(now.getFullYear(), now.getMonth(), 0).getDate();
    const prevEnd = new Date(prevFirst.getFullYear(), prevFirst.getMonth(), Math.min(now.getDate(), prevLastDay));
    return {
      from: iso(first), to: t,
      cf: iso(prevFirst), ct: iso(prevEnd),
      note: "vs same span last month",
    };
  }
  const f = customFrom || t;
  const tt = customTo || t;
  const a = parseDate(f), b = parseDate(tt);
  const len = Math.max(1, Math.round((b - a) / 86400000) + 1);
  return {
    from: f, to: tt,
    cf: iso(addDays(a, -len)), ct: iso(addDays(a, -1)),
    note: `vs previous ${len} day${len === 1 ? "" : "s"}`,
  };
}
function fmtDay(d) {
  return d.getDate() + " " + d.toLocaleString(undefined, { month: "short" });
}
function longDate(s) {
  return fmtDay(parseDate(s));
}
function download(name, text) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([text], { type: "text/csv" }));
  a.download = name;
  a.click();
}
function esc(s) { const d = document.createElement("div"); d.textContent = s; return d.innerHTML; }
function fmt$(v) { return "$" + (v || 0).toLocaleString(undefined, { maximumFractionDigits: 0 }); }
