-- 按接口文档简化（2026-11-30）：持仓、现金以券商上报为准，不再由流水推算。
-- 实测委托列表的成交量不可靠、query_history_trade 不可用，推算账本无法成立。
--
-- 去掉：流水账本、委托成交跟踪、产品费率（只用于估算费用）。
-- 保留：snapshot（只追加）。新增日终快照：每个交易日收盘后每个产品一份，作为留痕和以后算业绩的依据。

DROP TABLE order_track;
DROP TABLE ledger;
ALTER TABLE product DROP COLUMN commission_rate, DROP COLUMN min_commission;

ALTER TABLE snapshot ADD COLUMN kind text NOT NULL DEFAULT 'change' CHECK (kind IN ('change','eod'));
ALTER TABLE snapshot ADD COLUMN biz_date date;
CREATE UNIQUE INDEX snapshot_one_eod ON snapshot(product_id, biz_date) WHERE kind = 'eod';
