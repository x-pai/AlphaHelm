-- 第 2 阶段「守得住」：客户与适当性、目标、Mandate；风控预警；静默。见 docs/20-第2阶段实施.md。
-- evidence / objective / mandate 只追加：修改就新增一条，以最新为准。

CREATE TABLE client (
    id          bigserial PRIMARY KEY,
    code        text NOT NULL UNIQUE,                 -- C001
    name        text NOT NULL,
    kind        text NOT NULL DEFAULT '个人' CHECK (kind IN ('个人','机构')),
    risk_level  text CHECK (risk_level ~ '^C[1-5]$'),
    status      text NOT NULL DEFAULT '潜在' CHECK (status IN ('潜在','存续','已退出')),
    note        text NOT NULL DEFAULT '',
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE evidence (
    id          bigserial PRIMARY KEY,
    client_id   bigint NOT NULL REFERENCES client(id),
    kind        text NOT NULL CHECK (kind IN ('风险测评','资产证明','合同','双录','冷静期确认','回访')),
    date        date NOT NULL,
    expires_on  date,
    ref         text NOT NULL DEFAULT '',             -- 单据说明（编号、存放位置）
    created_by  bigint REFERENCES app_user(id),
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX evidence_client ON evidence(client_id, kind, date DESC);

ALTER TABLE product ADD COLUMN risk_level text CHECK (risk_level ~ '^R[1-5]$');

CREATE TABLE holding (
    product_id  bigint NOT NULL REFERENCES product(id),
    client_id   bigint NOT NULL REFERENCES client(id),
    signed_on   date NOT NULL,
    status      text NOT NULL DEFAULT '存续' CHECK (status IN ('存续','已退出')),
    created_by  bigint REFERENCES app_user(id),
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (product_id, client_id)
);

CREATE TABLE objective (
    id            bigserial PRIMARY KEY,
    product_id    bigint NOT NULL REFERENCES product(id),
    client_id     bigint NOT NULL REFERENCES client(id),
    content       jsonb NOT NULL,                     -- 目标收益、期限、可承受回撤、用钱计划、分红偏好
    note          text NOT NULL DEFAULT '',
    created_by    bigint REFERENCES app_user(id),
    created_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX objective_latest ON objective(product_id, client_id, id DESC);

CREATE TABLE mandate (
    id            bigserial PRIMARY KEY,
    product_id    bigint NOT NULL REFERENCES product(id),
    version       int NOT NULL,
    effective_on  date NOT NULL,
    clause        text NOT NULL DEFAULT '',           -- 合同条款号
    rules         jsonb NOT NULL,
    note          text NOT NULL DEFAULT '',
    created_by    bigint REFERENCES app_user(id),
    created_at    timestamptz NOT NULL DEFAULT now(),
    UNIQUE (product_id, version)
);

CREATE TRIGGER evidence_append_only  BEFORE UPDATE OR DELETE ON evidence  FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER objective_append_only BEFORE UPDATE OR DELETE ON objective FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER mandate_append_only   BEFORE UPDATE OR DELETE ON mandate   FOR EACH ROW EXECUTE FUNCTION forbid_change();

-- 预警：同一规则在同一对象上可以有多个主体（例如同一产品的两只证券各自越界）
ALTER TABLE alert ADD COLUMN subject text NOT NULL DEFAULT '';
DROP INDEX alert_one_open;
CREATE UNIQUE INDEX alert_one_open ON alert(rule, object_ref, subject) WHERE status <> '已关闭';

-- 静默：只限关注、知会，必须写原因
ALTER TABLE alert ADD COLUMN muted_until timestamptz;
ALTER TABLE alert ADD COLUMN mute_reason text;

-- 第 1 阶段的账本核对规则已停用（见 0002）：关闭遗留的打开预警
UPDATE alert SET status = '已关闭', closed_at = now(), close_reason = '规则已停用' WHERE rule LIKE 'ledger.%' AND status <> '已关闭';
