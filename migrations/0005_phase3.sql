-- 第 3 阶段「做得到」：投资决策、母单、产品订单、事件；未经系统决策成交的补录。见 docs/30-第3阶段实施.md。

CREATE TABLE decision (
    id             bigserial PRIMARY KEY,
    code           text NOT NULL UNIQUE,                 -- D20261130-001
    kind           text NOT NULL,                        -- 模型调仓 / 减仓 / 卖出 / 预案 / 经理判断
    instruction    text NOT NULL,                        -- 指令原文
    reason         text NOT NULL,
    exit_condition text NOT NULL DEFAULT '',
    reduces_risk   boolean NOT NULL,                     -- 只含卖出
    needs_release  boolean NOT NULL,                     -- 有「需放行」项，要风控放行
    status         text NOT NULL CHECK (status IN ('待放行','已批准','已取消')),
    created_by     bigint NOT NULL REFERENCES app_user(id),
    created_at     timestamptz NOT NULL DEFAULT now(),
    released_by    bigint REFERENCES app_user(id),
    released_at    timestamptz,
    reviewed_by    bigint REFERENCES app_user(id),       -- 降风险快道：风控事后复核
    reviewed_at    timestamptz,
    review_note    text
);

CREATE TABLE block_order (
    id           bigserial PRIMARY KEY,
    decision_id  bigint NOT NULL REFERENCES decision(id),
    code         text NOT NULL,
    side         text NOT NULL CHECK (side IN ('buy','sell')),
    total_qty    bigint NOT NULL,
    rule         text NOT NULL                           -- 分配规则（下单前锁定）
);

CREATE TABLE product_order (
    id           bigserial PRIMARY KEY,
    decision_id  bigint NOT NULL REFERENCES decision(id),
    block_id     bigint NOT NULL REFERENCES block_order(id),
    product_id   bigint NOT NULL REFERENCES product(id),
    agent_id     bigint REFERENCES agent(id),
    code         text NOT NULL,
    side         text NOT NULL CHECK (side IN ('buy','sell')),
    qty          bigint NOT NULL CHECK (qty > 0),
    price        numeric(12,4) NOT NULL,
    result       text NOT NULL,                          -- 事前检查最严结果
    checks       jsonb NOT NULL,
    notes        jsonb NOT NULL DEFAULT '[]',
    status       text NOT NULL CHECK (status IN ('待审批','待下发','暂存','已下发','已报','部分成交','全部成交','已撤','部成已撤','被拒','已作废','已过期')),
    cmd_id       text UNIQUE,
    dispatched_at timestamptz,
    ack_value    int,
    ack_msg      text,
    wtbh         text,
    matched_at   timestamptz,
    base_qty     bigint,                                 -- 下发时该证券的持仓（成交进度以持仓变化为准）
    filled       bigint NOT NULL DEFAULT 0,
    done_at      timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX product_order_open ON product_order(product_id, code) WHERE status IN ('待审批','待下发','暂存','已下发','已报','部分成交');

CREATE TABLE trade_event (
    id           bigserial PRIMARY KEY,
    decision_id  bigint NOT NULL REFERENCES decision(id),
    order_id     bigint REFERENCES product_order(id),
    at           timestamptz NOT NULL DEFAULT now(),
    action       text NOT NULL,
    note         text NOT NULL DEFAULT '',
    user_id      bigint REFERENCES app_user(id)
);
CREATE INDEX trade_event_decision ON trade_event(decision_id, id);

-- 未经系统决策的持仓变化：补录理由
CREATE TABLE attribution (
    id          bigserial PRIMARY KEY,
    product_id  bigint NOT NULL REFERENCES product(id),
    biz_date    date NOT NULL,
    code        text NOT NULL,
    qty         bigint NOT NULL,                         -- 解释的数量（买入为正）
    reason      text NOT NULL,
    created_by  bigint NOT NULL REFERENCES app_user(id),
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TRIGGER trade_event_append_only  BEFORE UPDATE OR DELETE ON trade_event  FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER block_order_append_only  BEFORE UPDATE OR DELETE ON block_order  FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER attribution_append_only  BEFORE UPDATE OR DELETE ON attribution  FOR EACH ROW EXECUTE FUNCTION forbid_change();
