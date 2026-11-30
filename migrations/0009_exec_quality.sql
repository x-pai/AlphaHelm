-- 执行质量与持续偏离：决策可以「结束」（未落地部分写明原因）；每日偏离记录。

ALTER TABLE decision DROP CONSTRAINT decision_status_check;
ALTER TABLE decision ADD CONSTRAINT decision_status_check CHECK (status IN ('待放行','已批准','已取消','已结束'));
ALTER TABLE decision ADD COLUMN closed_note text;

CREATE TABLE drift_log (
    product_id  bigint NOT NULL REFERENCES product(id),
    biz_date    date NOT NULL,
    model_code  text NOT NULL,
    drift       numeric(8,2) NOT NULL,     -- 偏离（个点）
    PRIMARY KEY (product_id, biz_date)
);
