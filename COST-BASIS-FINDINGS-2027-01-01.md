# Cost-basis findings — 2027-01-01

Raised while answering "is the true cost per unit of stock on hand being used for all
reports?". Three separate things came out of it, in order of impact.

---

## 1. The live instance's sales history is still on the pre-fix revenue basis (~9.4 points)

The `revenue = Price × Quantity` fix (`806a493`) is correct and was verified on a fresh
seed. **It has not corrected the running instance's history, and never will on its own.**

The connector pull is keyset-driven:

```
WHERE mv.TransType = 'T' AND mv.ID > {since} ... ORDER BY mv.ID ASC
```

`since` comes from `high_watermarks` (live: `sales` → `last_key = 703282`). Rows below the
mark are never re-read, so the upsert never revisits them. The fix therefore applies only
to sales ingested *after* it landed.

December 2026, all branches, `TransStatus='C'`:

| source | December total | vs AKPOS line totals |
|---|---|---|
| AKPOS, old basis `SUM(Price)` | 2,774,176.91 | −9.5% |
| AKPOS, line totals `SUM(Price×Qty)` | **3,066,743.96** | — |
| live HoS instance | 2,718,008.85 | **−11.4%** |
| fresh re-seed (post-fix) | 3,008,923.38 | −1.9% |

So the −11.4% live gap decomposes as **~9.4 points = the revenue-basis defect** and
**~1.9 points = lines the `ItemMovement`-driven join drops** (still present in a correct
fresh seed — the separate A2b defect).

**Consequence:** every margin/GP figure on the running instance is computed on
understated revenue. That includes the GP% basis work of the same day: the *fix* is real
(22.73% → 11.13% on the GST-exclusive basis), but both numbers sit on top of uncorrected
revenue. Do not treat live GP as final until history is re-pulled.

**Remedy:** a bounded re-pull that ignores the watermark for a date range, or a re-seed.

---

## 2. Two sale-line types carry different costs, and we mix them silently

AKPOS `TransLines.LineType` over the last 30 days:

| type | UPCs | lines | revenue |
|---|---|---|---|
| `S` | 818 | 43,906 | 1,643,804 |
| `N` | 3,223 | 47,895 | 1,376,569 |

Over 120 days the cost per unit differs sharply: **S 24.13, N 15.16**.

Their cost *behaviour* differs too:

- **`S` costs move continuously.** Absolut 1L has dozens of distinct sale costs (39.6672,
  39.7684, 40.3421, 40.4933 … 41.3500) against only four distinct received costs
  (39.92, 39.93, 41.35, 39.21). A discrete layer method can only emit those four values;
  a continuum means a **continuously updated weighted average** — receipt-derived.
- **`N` costs are drawn from a small discrete set** that includes the current master
  (41.35) — master-at-the-time behaviour.

The same UPC can carry both, at different costs: Waipara Hill Pinot is `S` at **6.95**
(the received cost) and `N` at **12.11** (master).

`sales_daily` stores no `line_type`, and the pull keeps no separation, so `cost_amount` is
an accidental blend of both bases with no way to tell them apart afterwards.

**Not established:** what `N` and `S` actually mean in AKPOS. Resolve before choosing a
basis. (818 UPCs for `S` vs 3,223 for `N` suggests a range/stock-controlled split, but the
same UPC appearing as both argues against a pure product-class split.)

---

## 3. The till cost is receipt-derived — the FIFO-on-hand method is a different question

Evidence that `tl.Cost` is receipt-derived rather than master:

- **Diplomatico**: master / `CostAve` 60.25, single receipt 12 @ 30.125 (23 Dec), sale on
  29 Dec costed at **30.125** — the received cost, not the master.
- **Disaronno**: sale-day costs 48.097 / 47.906 / 48.056 follow the running averages AKPOS
  writes per receipt (`receipt_lines.cost_ave_local` = 48.0971), not the master 48.25.
- **Waipara**: `S` lines at 6.95 (received) vs `N` at 12.11 (master).

So the reports' sale cost is already receipt-based in the `S` case. But it is **not** the
same quantity as `fifo_blend_avg_cost()`, which values the units *currently on hand* from
today's layers. Sales are costed at the moment of sale; stock is valued now. Both are
receipt-derived; they are not interchangeable.

Which one belongs on stock valuation depends on the costing method the POS uses for sales.
The `S` continuum says **weighted average**, not FIFO — in which case valuing stock on a
FIFO layer walk mixes two methods, and GP and stock valuation cannot reconcile. The FIFO
walk remains useful as a **diagnostic**: it is what exposed the stale/erroneous masters
(Waipara 12.11 vs 6.95 received; Clarity Navy Gin 200ml, master $1.00 vs receipt $45.92 on
$39.99 retail).

Branch-14 stock on hand, by basis (for scale):

| basis | value |
|---|---|
| master (what stock valuation uses today) | $661,593.60 |
| FIFO blend, layers newest-first (**the correct FIFO remainder**) | $654,254.82 |
| same walk oldest-first (a LIFO remainder, for contrast) | $650,502.06 |
| `items.cost_ave` | $661,156.73 |

**Correction (same day).** An earlier version of this note called the newest-first walk
"LIFO wearing a FIFO name". That was wrong. Under FIFO the *oldest* deliveries sell first,
so the units still on hand are the **newest** deliveries — walking the newest layers first
is exactly the FIFO remainder valuation, and the function is correctly named. (Walking the
oldest layers instead would be the LIFO remainder, which is the $650,502.06 row above.)

---

## 3b. A stock-value defect in the Overview, found while switching the cost surfaces

The Overview's group stock value was `SELECT upc, qty FROM stock_current GROUP BY upc, qty`.
The grouping is by (UPC, quantity), so any two branches holding the *same* quantity of the
same UPC collapsed into one row and the second branch's value disappeared. On the live data
**4,198 of 17,235 (upc, qty) pairs sit at more than one branch**, hiding **$417,560.47 — 12%
of stock value** — from the landing page, while the Stock report (which sums every row) showed
it. The two figures disagreed by exactly that amount ($3,065,555.80 vs $3,483,116.27).

Fixed by summing quantity per UPC, with a regression test that seeds two branches at the same
quantity. Unrelated to the cost basis: this was wrong before any of this work.

## 4. Fixed in our code the same day (all inside WebRMS-Next)

Everything here was avoidable distortion in our own cost derivation, not a POS problem.

**a. Layers were ordered by `receipts.id`, which does not track time.** The live data has
**313 of 3,941 receipts whose id order disagrees with their `logged` timestamp**, so layers
were being consumed in the wrong sequence. Now ordered by `r.logged DESC, r.id DESC`.

**b. Supplier returns were ignored.** Returns are `receipts.trans_type = 'Z'` with *positive*
quantities (37 lines, 200.2 units, $3,184.87), and `trans_type IN ('G','I')` excluded them
entirely, so returned units stayed in the layer pool as though they were still available —
which overstates cost when the return came off a newer delivery. They are now netted off the
newest layers first (`cost::net_layers`), the assumption consistent with the remainder
valuation. 33 of the 37 returned items also hold layers, so it bites.

**c. The method never engaged at group level.** With no branch, `soh` was hardcoded 0, so
every group-view cost fell back to the POS master cost. It now blends each branch holding
stock and weights by that branch's quantity (`cost::receipt_cost`).

**d. Cost derivation moved to `src/cost.rs`** — one implementation with its unit tests
(12), shared by promotions and, from here, the reports.

Combined effect on the live data, all branches on hand: **$3,462,734.78 → $3,462,673.72
(−$61.06)**, with 14 items moving by more than 50c (largest $21.30). Small in aggregate
because these are correctness fixes, not changes of basis — the money sits in the
master-cost errors (§1) and the basis choice (§3).
