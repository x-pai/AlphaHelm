-- AlphaHelm 第 1 阶段：看得见
-- 约定：金额 numeric（精确到 0.01 元），股数 bigint；业务日期按 Asia/Shanghai。
-- ledger / snapshot / alert_log / audit_log 只追加：触发器禁止 UPDATE 和 DELETE。

CREATE TABLE app_user (
    id            bigserial PRIMARY KEY,
    username      text NOT NULL UNIQUE,
    display_name  text NOT NULL,
    role          text NOT NULL CHECK (role IN ('经理','风控','交易员','运营','只读')),
    password_hash text NOT NULL,
    active        boolean NOT NULL DEFAULT true,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE session (
    token_hash text PRIMARY KEY,
    user_id    bigint NOT NULL REFERENCES app_user(id),
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE agent (
    id                bigserial PRIMARY KEY,
    code              text NOT NULL UNIQUE,          -- 如 TRD-01
    name              text NOT NULL,                 -- 如 交易机 A
    token_hash        text NOT NULL,
    bridge_url        text,
    version           text,
    last_heartbeat_at timestamptz,
    bridge_ok         boolean,
    bridge_error      text,
    created_at        timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE agent_capability (
    agent_id   bigint NOT NULL REFERENCES agent(id),
    method     text NOT NULL,
    ok         boolean NOT NULL,
    required   boolean NOT NULL,
    error      text,
    checked_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (agent_id, method)
);

CREATE TABLE product (
    id                  bigserial PRIMARY KEY,
    code                text NOT NULL UNIQUE,        -- 如 P01
    name                text NOT NULL,
    kind                text NOT NULL CHECK (kind IN ('一对一','多人')),
    holder              text NOT NULL,               -- 持有人说明（第 2 阶段接客户表）
    custodian           text,
    fund_account        text NOT NULL UNIQUE,        -- 资金账号；界面脱敏显示
    agent_id            bigint REFERENCES agent(id),
    units               numeric(20,2),               -- 份额（以 TA 为准，人工维护）
    commission_rate     numeric(10,6) NOT NULL DEFAULT 0.00025,
    min_commission      numeric(10,2) NOT NULL DEFAULT 5.00,
    status              text NOT NULL DEFAULT '存续' CHECK (status IN ('存续','清盘')),
    created_at          timestamptz NOT NULL DEFAULT now()
);

-- 每个产品最新一次上报（缓存，不是账本）
CREATE TABLE account_state (
    product_id     bigint PRIMARY KEY REFERENCES product(id),
    handle         bigint,
    ok             boolean NOT NULL DEFAULT false,
    error          text,
    last_report_at timestamptz,
    asset          jsonb,
    positions      jsonb,
    orders         jsonb,
    updated_at     timestamptz NOT NULL DEFAULT now()
);

-- 上报快照：内容变化时追加，作为流水来源
CREATE TABLE snapshot (
    id           bigserial PRIMARY KEY,
    product_id   bigint NOT NULL REFERENCES product(id),
    agent_id     bigint REFERENCES agent(id),
    reported_at  timestamptz NOT NULL,
    content_hash text NOT NULL,
    content      jsonb NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX snapshot_product ON snapshot(product_id, id DESC);

-- 已记账的委托累计成交（去重用）
CREATE TABLE order_track (
    product_id    bigint NOT NULL REFERENCES product(id),
    order_date    text NOT NULL,
    wtbh          text NOT NULL,
    filled_vol    bigint NOT NULL,
    filled_amount numeric(20,2) NOT NULL,
    updated_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (product_id, order_date, wtbh)
);

CREATE TABLE ledger (
    id            bigserial PRIMARY KEY,
    product_id    bigint NOT NULL REFERENCES product(id),
    biz_date      date NOT NULL,
    kind          text NOT NULL CHECK (kind IN ('opening','buy','sell','dividend','bonus','adjust','reversal')),
    code          text,
    qty           bigint NOT NULL DEFAULT 0,
    amount        numeric(20,2) NOT NULL DEFAULT 0,   -- 现金变化（不含费用）
    fee           numeric(20,2) NOT NULL DEFAULT 0,   -- 费用（正数，从现金扣除）
    fee_estimated boolean NOT NULL DEFAULT false,
    cost          numeric(20,2) NOT NULL DEFAULT 0,   -- 期初或送转的成本
    reverses      bigint REFERENCES ledger(id),
    source_kind   text NOT NULL CHECK (source_kind IN ('snapshot','order','manual')),
    source_ref    text NOT NULL,                      -- 快照 id、委托号或人工说明
    note          text,
    created_by    bigint REFERENCES app_user(id),
    created_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ledger_product ON ledger(product_id, id);
CREATE UNIQUE INDEX ledger_one_reversal ON ledger(reverses) WHERE reverses IS NOT NULL;

CREATE TABLE security (
    code       text PRIMARY KEY,
    name       text,
    industry   text,
    is_st      boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE alert (
    id           bigserial PRIMARY KEY,
    rule         text NOT NULL,
    object_kind  text NOT NULL,                       -- agent / product / feed / ledger
    object_ref   text NOT NULL,
    level        text NOT NULL CHECK (level IN ('紧急','需处理','关注','知会')),
    category     text NOT NULL,                       -- 连接 / 执行 / 风控 / 现金 / 约定 / 核对
    title        text NOT NULL,
    detail       jsonb NOT NULL,                      -- 触发值、阈值、诊断
    roles        text[] NOT NULL,
    status       text NOT NULL DEFAULT '打开' CHECK (status IN ('打开','已认领','已关闭')),
    claimed_by   bigint REFERENCES app_user(id),
    claimed_at   timestamptz,
    escalation   int NOT NULL DEFAULT 0,
    opened_at    timestamptz NOT NULL DEFAULT now(),
    closed_at    timestamptz,
    close_reason text
);
CREATE UNIQUE INDEX alert_one_open ON alert(rule, object_ref) WHERE status <> '已关闭';

CREATE TABLE alert_log (
    id         bigserial PRIMARY KEY,
    alert_id   bigint NOT NULL REFERENCES alert(id),
    at         timestamptz NOT NULL DEFAULT now(),
    action     text NOT NULL,                         -- 触发 / 级别变化 / 通知 / 认领 / 升级 / 核验关闭 / 人工关闭
    note       text,
    user_id    bigint REFERENCES app_user(id)
);

CREATE TABLE notify_route (
    id     bigserial PRIMARY KEY,
    level  text NOT NULL,
    role   text NOT NULL,
    tag    text NOT NULL                              -- Apprise 标签；渠道密钥配置在 Apprise 一侧
);

CREATE TABLE audit_log (
    id        bigserial PRIMARY KEY,
    at        timestamptz NOT NULL DEFAULT now(),
    user_id   bigint REFERENCES app_user(id),
    object    text NOT NULL,
    action    text NOT NULL,
    before    jsonb,
    after     jsonb
);

CREATE FUNCTION forbid_change() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION '% 只追加，不允许 %', TG_TABLE_NAME, TG_OP;
END $$ LANGUAGE plpgsql;

CREATE TRIGGER ledger_append_only    BEFORE UPDATE OR DELETE ON ledger    FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER snapshot_append_only  BEFORE UPDATE OR DELETE ON snapshot  FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER alert_log_append_only BEFORE UPDATE OR DELETE ON alert_log FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER audit_append_only     BEFORE UPDATE OR DELETE ON audit_log FOR EACH ROW EXECUTE FUNCTION forbid_change();

INSERT INTO notify_route(level, role, tag) VALUES
  ('紧急','交易员','trader'), ('紧急','经理','manager'), ('紧急','风控','risk'),
  ('需处理','交易员','trader'), ('需处理','经理','manager'), ('需处理','运营','ops'), ('需处理','风控','risk'),
  ('知会','交易员','trader');
