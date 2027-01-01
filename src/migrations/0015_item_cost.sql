-- Our own receipt-derived unit cost, materialised.
--
-- WebRMS-Next cannot correct the POS item master, and that master is measurably
-- wrong: of 2,161 stocked items with receipt history at one branch, 268 carry a
-- master cost that disagrees with their own supplier invoices by more than 5%.
-- So cost is derived from receipts we hold and reconcile, and cached here rather
-- than recomputed per item per request (the stock report alone covers 3,011
-- items, Dept & Product 7,302).
--
-- branch_id 0 holds the group figure: each branch holding stock costed on its own
-- quantity, weighted by quantity — not a fallback to the master cost.
--
-- `source` is never implied: 'fifo' = every on-hand unit costed from a receipt
-- layer, 'blend' = partly (the remainder at master cost), 'master' = no usable
-- layers at all. qty_covered / qty_fallback record that split.
CREATE TABLE IF NOT EXISTS item_cost (
    upc          TEXT    NOT NULL,
    branch_id    INTEGER NOT NULL,
    unit_cost    REAL    NOT NULL,
    source       TEXT    NOT NULL,
    soh          REAL    NOT NULL,
    qty_covered  REAL    NOT NULL DEFAULT 0,
    qty_fallback REAL    NOT NULL DEFAULT 0,
    computed_at  TEXT    NOT NULL,
    PRIMARY KEY (upc, branch_id)
);

CREATE INDEX IF NOT EXISTS idx_item_cost_source ON item_cost(source, branch_id);
