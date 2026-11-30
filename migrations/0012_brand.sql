-- 客户品牌：月报等对客户的材料上显示的管理人信息（只有一行）
CREATE TABLE brand (
    id          integer PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    company     text NOT NULL DEFAULT '',   -- 管理人全称
    short_name  text NOT NULL DEFAULT '',   -- 简称
    reg_no      text NOT NULL DEFAULT '',   -- 基金业协会登记编号
    contact     text NOT NULL DEFAULT '',   -- 联系方式（电话、邮箱、地址）
    footer      text NOT NULL DEFAULT '',   -- 页脚声明（风险提示之外的补充）
    accent      text NOT NULL DEFAULT '',   -- 报告主色 #RRGGBB，空为默认
    logo        text NOT NULL DEFAULT '',   -- data:image/...;base64,...
    updated_at  timestamptz,
    updated_by  bigint REFERENCES app_user(id)
);
INSERT INTO brand(id) VALUES (1);
