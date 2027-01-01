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
| FIFO blend, layers newest-first (as coded) | $654,254.82 |
| FIFO blend, layers oldest-first | $650,502.06 |
| `items.cost_ave` | $661,156.73 |

Also open: `fifo_blend_avg_cost()` consumes layers newest-first, so it is LIFO wearing a
FIFO name — one bad recent receipt drags the whole on-hand cost (Disaronno's newest layer
is 6 @ 96.50, exactly 2× every other layer).
