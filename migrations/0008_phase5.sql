-- 第 5 阶段「说得清」：自算净值（无估值表时替代）、复盘、月报、AI 运行记录。见 docs/50-第5阶段实施.md。

ALTER TABLE valuation ADD COLUMN source text NOT NULL DEFAULT '托管' CHECK (source IN ('托管','自算'));
ALTER TABLE valuation ADD COLUMN detail jsonb;          -- 自算的构成：资产、费用、份额来源、价格来源

CREATE TABLE decision_review (
    id           bigserial PRIMARY KEY,
    decision_id  bigint NOT NULL REFERENCES decision(id),
    verdict      text NOT NULL CHECK (verdict IN ('对','错','待定')),
    judgement    jsonb NOT NULL,                     -- 判断：各证券决策时价格与复盘时价格
    execution    jsonb NOT NULL,                     -- 落地：完成率、成交情况
    lesson       text NOT NULL,
    created_by   bigint NOT NULL REFERENCES app_user(id),
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER decision_review_append_only BEFORE UPDATE OR DELETE ON decision_review FOR EACH ROW EXECUTE FUNCTION forbid_change();

-- 决策时的价格（复盘「判断」用）：确认时记录各证券的现价
ALTER TABLE decision ADD COLUMN prices jsonb NOT NULL DEFAULT '{}';
ALTER TABLE decision ADD COLUMN review_due date;
ALTER TABLE product_order ADD COLUMN filled_price numeric(12,4);   -- 委托列表里的成交均价（有就记）

CREATE TABLE report (
    id            bigserial PRIMARY KEY,
    product_id    bigint NOT NULL REFERENCES product(id),
    client_id     bigint NOT NULL REFERENCES client(id),
    period        text NOT NULL,                     -- 2026-11
    status        text NOT NULL DEFAULT '草稿' CHECK (status IN ('草稿','已发送')),
    data          jsonb NOT NULL,                    -- 生成时冻结的数据块
    view_text     text NOT NULL DEFAULT '',          -- 经理观点
    checks        jsonb,                             -- 最近一次合规检查
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    updated_by    bigint REFERENCES app_user(id),
    sent_at       timestamptz,
    sent_by       bigint REFERENCES app_user(id),
    sent_via      text,
    UNIQUE (product_id, client_id, period)
);

CREATE TABLE ai_run (
    id            bigserial PRIMARY KEY,
    at            timestamptz NOT NULL DEFAULT now(),
    user_id       bigint REFERENCES app_user(id),
    feature       text NOT NULL,                     -- 解释 / 起草 / 抽取 / 审查 / 翻译指令
    model         text,
    prompt_version text NOT NULL,
    data_hash     text NOT NULL,
    input         text NOT NULL,                     -- 发送给模型的内容（已脱敏）
    output        text,
    unverified    jsonb,                             -- 溯源检查未通过的数字
    ms            int,
    tokens        int,
    error         text
);
CREATE TRIGGER ai_run_append_only BEFORE UPDATE OR DELETE ON ai_run FOR EACH ROW EXECUTE FUNCTION forbid_change();
