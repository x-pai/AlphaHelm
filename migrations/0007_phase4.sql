-- 第 4 阶段「算得清」：费率、客户层记录、份额批次、托管估值表、核对。见 docs/40-第4阶段实施.md。

CREATE TABLE fee_rule (
    id            bigserial PRIMARY KEY,
    product_id    bigint NOT NULL REFERENCES product(id),
    effective_on  date NOT NULL,
    mgmt_rate     numeric(8,6) NOT NULL,        -- 管理费年费率，如 0.015
    custody_rate  numeric(8,6) NOT NULL,        -- 托管费年费率
    perf_rate     numeric(8,6) NOT NULL,        -- 业绩报酬提成比例，如 0.20
    perf_months   int[] NOT NULL DEFAULT '{12}',-- 固定计提月份（当月最后一个交易日）
    note          text NOT NULL DEFAULT '',
    created_by    bigint REFERENCES app_user(id),
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE client_flow (
    id          bigserial PRIMARY KEY,
    product_id  bigint NOT NULL REFERENCES product(id),
    client_id   bigint NOT NULL REFERENCES client(id),
    kind        text NOT NULL CHECK (kind IN ('认购','申购','赎回','现金分红','红利再投资','业绩报酬','冲销')),
    confirm_on  date NOT NULL,                  -- TA 确认日
    units       numeric(20,2) NOT NULL,         -- 份额变化（赎回、业绩报酬扣份额为负）
    amount      numeric(20,2) NOT NULL,         -- 金额（客户投入为负、取回为正；业绩报酬为负）
    nav         numeric(12,4) NOT NULL,         -- 确认净值
    reverses    bigint REFERENCES client_flow(id),
    ref         text NOT NULL DEFAULT '',       -- 单据说明
    created_by  bigint REFERENCES app_user(id),
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX client_flow_one_reversal ON client_flow(reverses) WHERE reverses IS NOT NULL;

CREATE TABLE lot (
    id          bigserial PRIMARY KEY,
    product_id  bigint NOT NULL REFERENCES product(id),
    client_id   bigint NOT NULL REFERENCES client(id),
    flow_id     bigint NOT NULL REFERENCES client_flow(id),
    confirm_on  date NOT NULL,
    nav         numeric(12,4) NOT NULL,
    hwm         numeric(12,4) NOT NULL,
    units       numeric(20,2) NOT NULL,
    remaining   numeric(20,2) NOT NULL
);

CREATE TABLE valuation (
    id          bigserial PRIMARY KEY,
    product_id  bigint NOT NULL REFERENCES product(id),
    val_date    date NOT NULL,
    nav         numeric(12,4) NOT NULL,
    cum_nav     numeric(12,4),
    net_asset   numeric(20,2) NOT NULL,
    units       numeric(20,2) NOT NULL,
    cash        numeric(20,2),
    file_name   text NOT NULL,
    custodian   text,
    created_by  bigint REFERENCES app_user(id),
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX valuation_latest ON valuation(product_id, val_date DESC, id DESC);

CREATE TABLE valuation_line (
    valuation_id bigint NOT NULL REFERENCES valuation(id),
    subject      text NOT NULL,
    code         text,                          -- 证券代码（带交易所后缀）
    name         text NOT NULL,
    qty          numeric(20,2),
    cost         numeric(20,2),
    mv           numeric(20,2)
);
CREATE INDEX valuation_line_v ON valuation_line(valuation_id);

CREATE TABLE recon (
    id           bigserial PRIMARY KEY,
    product_id   bigint NOT NULL REFERENCES product(id),
    val_date     date NOT NULL,
    valuation_id bigint NOT NULL REFERENCES valuation(id),
    item         text NOT NULL,                  -- 证券代码 / 现金 / 份额
    custody      numeric(20,2),
    broker       numeric(20,2),
    status       text NOT NULL DEFAULT '待查' CHECK (status IN ('待查','已解释','已消除')),
    note         text,
    updated_by   bigint REFERENCES app_user(id),
    updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TRIGGER fee_rule_append_only    BEFORE UPDATE OR DELETE ON fee_rule    FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER client_flow_append_only BEFORE UPDATE OR DELETE ON client_flow FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER valuation_append_only   BEFORE UPDATE OR DELETE ON valuation   FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER valuation_line_append_only BEFORE UPDATE OR DELETE ON valuation_line FOR EACH ROW EXECUTE FUNCTION forbid_change();
