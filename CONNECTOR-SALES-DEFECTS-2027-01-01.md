# Connector sales defects found by live verification (2027-01-01)

**Scope:** full live check of WebRMS-Next @ `fa18263` against the real AKPOS system
(`gg-core-hos` = `100.71.113.111`, reached over the work tailnet through a loopback relay).
**Method:** seed the app from the live database, then compare *its own stored numbers* with the
live rows using `tsql` (FreeTDS) — not with the app's other endpoints.

Two defects in the **sales pull** were found. Everything else that was checked reconciled exactly.

---

## D1 — revenue is stored as the *unit* price, not the line total (money understated ~12%)

`src/connector/hos.rs:441-448` (`pull_sales`) selects `CAST(tl.Price AS FLOAT)` and the ingest
binds it straight into `sales_daily.revenue` (`src/ingest.rs:158`), while cost is multiplied by
quantity (`cost * units`). In AKPOS, `TransLines.Price` is the **per-unit** price.

Evidence — branch 14 (Mount), **2026-12-30**, one completed trading day:

| Measure (live `tsql`) | Value |
|---|---|
| `SUM(tl.Price)` | **31,227.87** |
| `SUM(tl.Price * tl.Quantity)` | **35,019.22** |
| `SUM(tl.SubBeforeTax)` | 30,852.18 (= 35,480.00 / 1.15) |
| `SUM(TotalAfterTax)` over completed tickets | **35,480.00** |
| `SUM(tl.Cost * tl.Quantity)` | 24,087.30 |
| **WebRMS-Next `sales_daily.revenue` (same branch/day)** | **31,227.87** ← equals `SUM(Price)` exactly |
| **WebRMS-Next `sales_daily.cost_amount`** | **24,087.30** ← exact |

Proof that `Price` is per-unit, from the live lines themselves (branch 14, 2026-12-30):

| UPC | Item | Qty | `TransLines.Price` | `Items.Price1` |
|---|---|---|---|---|
| 5060108450881 | Fever Tree Elderflower | 8 | 7.99 | 7.99 |
| 9414339612970 | Tuatara Hazy IPA 6pk | 5 | 21.95 (promo) | 24.99 |
| 9329982021089 | Asahi Super Dry 12pk | 4 | 27.50 (promo) | 33.99 |

`Price == Price1` for non-promo lines ⇒ unit price. And `SUM(Price×Qty) == SUM(SubBeforeTax)×1.15
== SUM(ticket TotalAfterTax)` ⇒ the correct line revenue is `Price × Quantity` (GST-inclusive).

**Impact:** every money figure derived from `sales_daily` is understated wherever a basket has a
line with quantity > 1 — Daily Sales, Dept & Product, movers, Overview, and Store Ranking gross /
GP%. Group level, same day, branches 10–17: stored **118,592.73** vs line-total **131,526.36** vs
tills **133,491.44**. GP% is understated too: Mount on 2027-01-01 displays **14.4%** where the
correct basis gives **~21.9%**.

**Fix (one expression):** `pull_sales` must return `Price × Quantity` (or `SubBeforeTax`, but then
the GST-inclusive assumption in `daily_summary` (`gross_total = SUM(revenue)`, `gross_excl = /1.15`)
has to change as well — `Price × Quantity` keeps that model intact and reproduces the old WebRMS's
`Net` exactly after `/1.15`). Requires a re-seed (or a backfill) to correct existing rows.

## D2 — the pull is driven by `ItemMovement`, which drops ~1.3% of lines

`pull_sales` starts `FROM ItemMovement mv` and inner-joins `TransLines` on
`(UPC, TransNo, Branch, Station)`. Lines with no matching movement row never reach `sales_daily`.
The old WebRMS measured `TransLines` joined to `TransHeaders` (with
`LineType IN ('N','S') AND ISNULL(IsVoided,0)=0`), which reconciles to the tills.

Branch 14, 2026-12-30:

| Population | Lines | Σ (Price × Qty) |
|---|---|---|
| A — `ItemMovement` → `TransLines` (what Next pulls) | 1,099 | 35,019.22 |
| B — `TransLines` → `TransHeaders` (old WebRMS / till) | 1,117 | **35,480.00** |
| — | gap: **18 lines, 460.78 (1.3%)** | |

`ItemMovement.TransType='T'` rows joined to completed headers = 1,117 across 654 transactions, so
the movement table has the rows; the join key is what loses them. Voided lines are also **not**
filtered by Next (`IsVoided` is ignored) — magnitude not measured.

**Fix (design-level, not a one-liner):** drive the sales pull from `TransLines` + `TransHeaders`,
which also removes the `ItemMovement` dependency for sales (the movement table is still the right
source for stock). That changes the incremental keyset: today it is `movement.ID`; a line-driven
pull needs a different high-water key (`TransLines` has no comparable monotonic ID to page on —
probably `(TransNo, Station, UPC)` with header `Logged` bounds, or a per-day windowed pull).

---

## Verified correct against live data (same session)

| Area | Check | Result |
|---|---|---|
| Transactions | `sales_hourly.txns` b14 2026-12-30 = **654** | == live completed-ticket count 654 ✓ |
| Hourly turnover | `sales_hourly.net` = **35,480.00** | == live ticket total ✓ (the *correct* figure — inconsistent with `sales_daily` for the same day) |
| Payments | `sales_payment` per media vs `TransPayments` | VISA 406/21,194.76 · MC 110/5,704.29 · EFTPOS 77/4,986.36 · CASH 65/3,895.40 · ACCOUNT 2/433.15 — all exact ✓ |
| Receipts | `receipts` vs `SMHeaders.TotalCost` b14 2026-12-30 | G 5/40,429.11 · P 2/11,649.35 — exact ✓ |
| Units | `sales_daily.units` b14 2027-01-01 = 362 | == live `SUM(Quantity)` 362 ✓ |
| Cost | `sales_daily.cost_amount` | exact (24,087.30) ✓ |
| Stock | `stock_current` 23,416 rows, valuation = qty × per-unit cost | per-unit cost is correct ⇒ valuation sound ✓ |
| Seed completeness | seed line: items 7,302 · stock 23,416 · sale lines 307,440 → 215,911 daily rows · receipts 3,938 · ap 157 · promos 29,226 · rbp 201 · ext 18,146 · basket 17,383 | ✓ |

## Not verified / open

- **`parity` (the count-based cutover gate) never completed** — it ran >60 min over the
  relayed tailnet link and was killed. It compares row *counts*, which is exactly why it would
  have passed here: the counts are right, the money is not. Treat the money defects as something
  the parity gate cannot catch.
- **AP looks frozen**: `ap_invoices` holds 157 rows, latest `invoice_date` **2026-10-29**, across all
  branches. Either the live AP data stops there or the AP pull needs a look — not yet determined.
- Auto-flip (PO → pending_receipt on a P receipt) and the Remote-HoS relay leg were not exercised
  in this session.
- Voided-line filtering (`IsVoided`) — deliberately left in place for now.

## Date of record

All live numbers captured 2027-01-01 against the production AKPOS database, read-only.
