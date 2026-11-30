-- 晨报、收盘报的发送记录（每个交易日每种一次；服务端重启不重复发）
CREATE TABLE digest_log (
    biz_date  date NOT NULL,
    kind      text NOT NULL CHECK (kind IN ('晨报','收盘报')),
    sent_at   timestamptz NOT NULL DEFAULT now(),
    result    text NOT NULL,
    PRIMARY KEY (biz_date, kind)
);
