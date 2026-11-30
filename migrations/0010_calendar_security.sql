-- 交易日历（来自扶摇，每天刷新）；账号安全（登录失败锁定）
CREATE TABLE trading_day (
    date  date PRIMARY KEY
);
CREATE TABLE calendar_range (
    id        int PRIMARY KEY CHECK (id = 1),
    from_date date NOT NULL,
    to_date   date NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE app_user ADD COLUMN failed_logins int NOT NULL DEFAULT 0;
ALTER TABLE app_user ADD COLUMN locked_until timestamptz;
ALTER TABLE app_user ADD COLUMN password_changed_at timestamptz;
