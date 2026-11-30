-- 模型组合（按版本，只追加）与委托的组合方式（跟随模型或定制；锁定、排除个股）
CREATE TABLE model (
    id          bigserial PRIMARY KEY,
    code        text NOT NULL,                     -- S1
    name        text NOT NULL,
    version     int NOT NULL,
    weights     jsonb NOT NULL,                    -- 证券代码 → 权重 %
    note        text NOT NULL DEFAULT '',
    created_by  bigint REFERENCES app_user(id),
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (code, version)
);
CREATE TRIGGER model_append_only BEFORE UPDATE OR DELETE ON model FOR EACH ROW EXECUTE FUNCTION forbid_change();

CREATE TABLE product_model (
    product_id  bigint PRIMARY KEY REFERENCES product(id),
    model_code  text,                              -- 空 = 定制（经理直接管理）
    locked      text[] NOT NULL DEFAULT '{}',
    excluded    text[] NOT NULL DEFAULT '{}',
    updated_by  bigint REFERENCES app_user(id),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
