// Where the cost figures on screen come from.
//
// WebRMS-Next derives cost from the receipts it holds (`item_cost`), not the POS
// item master: the master disagrees with the item's own supplier invoices for
// ~12% of stocked items, and correcting the POS is not ours to do — that is the
// premise of this project. A figure whose basis is invisible is how the original
// confusion started, so every cost surface shows this line.
//
// The figures come from /api/cost/coverage, which reads the same materialised
// table the reports do — so the label cannot drift from the number it describes.
const CACHE_MS = 60_000;
let cache = { at: 0, value: null };

/** Coverage summary, or null if it cannot be read (the label is then omitted). */
export async function costBasis(API) {
  const now = Date.now();
  if (cache.value && now - cache.at < CACHE_MS) return cache.value;
  try {
    const c = await API.get("/api/cost/coverage");
    const by = Object.fromEntries((c.by_source || []).map((s) => [s.source, s]));
    const pct = (k) => (by[k] ? by[k].value_pct : 0);
    const items = (k) => (by[k] ? by[k].items : 0);
    const value = {
      branch: c.branch,
      receipted_pct: pct("fifo") + pct("blend"),
      master_pct: pct("master"),
      master_items: items("master"),
      unreceipted_items: items("blend") + items("master"),
      total_value: c.total_value || 0,
      corrected: c.corrections_count || 0,
      corrected_drifted: c.corrections_drifted || 0,
    };
    cache = { at: now, value };
    return value;
  } catch {
    cache = { at: 0, value: null }; // next surface retries
    return null;
  }
}

/**
 * A one-line HTML summary of the cost basis. Returns "" when the basis cannot be
 * read, so callers can interpolate it unconditionally.
 *
 * Deliberately quotes no dollar total. The coverage figure is a slightly
 * different population from the report beside it — `item_cost` covers items with
 * positive stock rows, while the stock report also carries the 17 items whose net
 * on-hand is negative (≈$8.5k) — and two totals that disagree by an unexplained
 * margin is the exact confusion this line exists to prevent. The share is the
 * point; the valuation is already on screen.
 */
export function correctionNote(c) {
  if (!c || !c.corrected) return "";
  const n = c.corrected === 1 ? "1 corrected receipt" : `${c.corrected} corrected receipts`;
  const bad = c.corrected_drifted
    ? ` · <strong>${c.corrected_drifted} needs review</strong>`
    : "";
  return ` · ${n}${bad}`;
}

export async function costBasisLine(API) {
  const b = await costBasis(API);
  if (!b) return "";
  return (
    `<div class="cost-basis">Cost basis: receipted layers ` +
    `<b>${b.receipted_pct.toFixed(1)}%</b> of stock value` +
    ` · POS master fallback ${b.master_pct.toFixed(1)}%` +
    ` (${b.unreceipted_items} items without a supplier receipt)` +
    correctionNote(b) +
    `</div>`
  );
}

/**
 * A one-line note for a SALES surface whose cost/GP figure is now on our basis.
 *
 * Sales cost used to be whatever the tills were told, and every GP% on every sales
 * report inherited it — 1.64 points of GP understated on the full history. It is now
 * our receipt-derived basis (each sale priced from the pool as it stood on its own
 * day), so the number on screen is *not* the number the POS would print. The reader
 * is entitled to know that, and to know how far apart they are, without being asked
 * to take it on trust.
 *
 * Returns "" when there is nothing worth saying — no till figure available, or the
 * two bases agree to within a rounding whisker.
 */
export function salesCostNote(ours, till) {
  if (!till || !ours) return "";
  const money = (v) => "$" + v.toLocaleString(undefined, { maximumFractionDigits: 2 });
  const diff_pct = ((ours - till) / till) * 100;
  if (Math.abs(diff_pct) < 0.05) return "";
  const dir = till > ours ? "more" : "less";
  return (
    `<div class="cost-basis">Cost of sales is our receipt-derived basis` +
    ` · the tills recorded <b>${money(till)}</b> for the same window` +
    ` — <b>${Math.abs(diff_pct).toFixed(1)}%</b> ${dir} than ours (${money(ours)})</div>`
  );
}
