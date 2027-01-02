-- Cost of sales now means *our* cost.
--
-- `sales_daily.cost_amount` has always been the POS's own recorded figure, and that
-- figure is the thing this project exists to replace: it is built from whatever the
-- tills were told, it carries different bases for `N` and `S` lines, and on the full
-- history it understates GP by 1.64 points against the receipts we hold. Reports were
-- reading it directly, so every GP% on every sales surface inherited the defect.
--
-- The fix is not a parallel column that each report has to remember to use — that is
-- how one surface ends up on the wrong basis and the ambiguity starts again. Instead
-- the aggregate itself carries our basis:
--
--   cost_amount       — cost of sales on our receipt-derived basis (`sales_lines.cost_ours`)
--   cost_till_amount  — what the tills recorded, kept beside it so a report can say so
--   line_margin       — revenue less `cost_amount`, so margin follows the same basis
--
-- Existing rows are copied across, which is exact at this instant: right now
-- `cost_amount` still *is* the till's figure. `webrms-next repull` then recomputes both
-- columns from the carried lines (and `derive_sales_daily` keeps them right for every
-- window pulled afterwards). Nothing reads `cost_till_amount` for its arithmetic; it is
-- there for disclosure.

ALTER TABLE sales_daily ADD COLUMN cost_till_amount REAL;

UPDATE sales_daily SET cost_till_amount = cost_amount;
