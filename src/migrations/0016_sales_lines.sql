-- The transaction data itself, carried into our own database.
--
-- Until now we held only aggregates (`sales_daily` / `sales_hourly`), and that is
-- why several questions could not be answered from our own data: cost could not be
-- sliced by hour (the aggregate is daily), `LineType` was dropped so the two cost
-- bases AKPOS uses were blended into one figure, and a historical cost restatement
-- had to apply *today's* item_cost to old sales.
--
-- AKPOS's whole history is 223,562 tickets / 322,860 lines, so carrying it is
-- cheap — tens of MB against a database already holding the stock and receipts.
--
-- Two rules, both deliberate:
--
-- 1. Source columns are immutable. `cost_till` is what the POS recorded; our own
--    figure sits beside it in `cost_ours`, with `cost_ours_source` (fifo | blend |
--    master | corrected) and `cost_ours_asof` saying which basis it is and what it
--    is dated to. Never overwrite a source value with ours: an invisible
--    divergence between the two is the defect this project exists to remove.
--
-- 2. No foreign key to `items`. This table mirrors what the tills sold, and a till
--    sells codes the item master has no row for (`MAN_DISCOUNT`, bags, gift cards).
--    A constraint here once dropped real revenue; the aggregate still stands up a
--    flagged placeholder for those codes, but the raw line is never refused.
--
-- The aggregates stay — they are what the reports read and they are fast — but
-- they are derived from these tables, so there is one source of truth.

CREATE TABLE IF NOT EXISTS sales_tickets (
    branch_id        INTEGER NOT NULL,
    trans_no         TEXT    NOT NULL,
    station          INTEGER NOT NULL,
    logged           TEXT    NOT NULL,   -- local time, as the till logged it
    logged_utc       TEXT,
    trans_type       TEXT,
    trans_status     TEXT,
    the_user         TEXT,
    salesperson      TEXT,
    customer         TEXT,
    receipt_no       TEXT,
    lines_no         INTEGER,
    total_before_tax REAL,
    total_after_tax  REAL,
    rounding         REAL,
    scan_time        REAL,
    pay_time         REAL,
    shift_id         TEXT,
    source           TEXT    NOT NULL DEFAULT 'new-hos',
    pulled_at        TEXT    NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (branch_id, trans_no, station)
);

CREATE INDEX IF NOT EXISTS idx_sales_tickets_logged ON sales_tickets(logged);

CREATE TABLE IF NOT EXISTS sales_lines (
    branch_id      INTEGER NOT NULL,
    trans_no       TEXT    NOT NULL,
    station        INTEGER NOT NULL,
    line           INTEGER NOT NULL,
    sale_date      TEXT    NOT NULL,     -- local date; the reporting grain
    upc            TEXT    NOT NULL,
    line_type      TEXT,                 -- 'N' standard | 'S' discounted (different cost bases)
    quantity       REAL    NOT NULL DEFAULT 0,
    price          REAL    NOT NULL DEFAULT 0,   -- per unit, as recorded
    sub_before_tax REAL,
    sub_after_tax  REAL,
    discount_id    INTEGER,
    tax_no         INTEGER,
    is_voided      INTEGER NOT NULL DEFAULT 0,
    reason         TEXT,
    cost_till      REAL    NOT NULL DEFAULT 0,   -- per unit, as the POS recorded it
    cost_ours      REAL,                         -- our receipt-derived basis
    cost_ours_source TEXT,                       -- fifo | blend | master | corrected
    cost_ours_asof TEXT,                         -- what date that figure is as of
    source         TEXT    NOT NULL DEFAULT 'new-hos',
    pulled_at      TEXT    NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (branch_id, trans_no, station, line)
);

-- window replacement and date-range reporting
CREATE INDEX IF NOT EXISTS idx_sales_lines_date ON sales_lines(sale_date, branch_id);
-- the cost replay and per-item history
CREATE INDEX IF NOT EXISTS idx_sales_lines_upc ON sales_lines(upc, sale_date);
