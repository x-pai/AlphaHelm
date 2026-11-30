-- 通达信证券资料（C 端随账户信息上报，见 docs/reference/tdx/实测记录.md 第六次）。
-- 与扶摇的 name / industry / is_st 分列保存，互不覆盖。
ALTER TABLE security ALTER COLUMN is_st DROP NOT NULL;
ALTER TABLE security ADD COLUMN tdx_name     text;
ALTER TABLE security ADD COLUMN tdx_industry text;
ALTER TABLE security ADD COLUMN tdx_is_st    boolean;
ALTER TABLE security ADD COLUMN total_shares bigint;          -- 总股本（股）
ALTER TABLE security ADD COLUMN float_shares bigint;          -- 流通股本（股）
ALTER TABLE security ADD COLUMN min_price    numeric(12,4);   -- 最小价位
ALTER TABLE security ADD COLUMN zt_price     numeric(12,4);   -- 当日涨停价
ALTER TABLE security ADD COLUMN dt_price     numeric(12,4);   -- 当日跌停价
ALTER TABLE security ADD COLUMN suspended    boolean;         -- 停牌
ALTER TABLE security ADD COLUMN hq_date      date;            -- 涨跌停价对应的行情日期
ALTER TABLE security ADD COLUMN tdx_at       timestamptz;
