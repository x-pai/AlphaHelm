#!/usr/bin/env python3
"""第 2 阶段开发种子数据（全部虚构）：客户、适当性证据、产品风险等级、目标、Mandate、签约。

在 seed-dev.sh 之后运行（产品 P01–P08 已存在）：
    ALPHAHELM_ADMIN_PASSWORD=... python3 fixtures/seed-phase2.py

刻意安排的情况，用来看风控预警：
- P05 单票上限 30%（禁止级），中芯类持仓约 34%：紧急，附「卖到 95%」建议
- P07 银行行业上限 60%（确认级），银行合计约 100%：需处理
- P01 权益上限 85%，当前约 81%：接近上限（关注）
- P06 客户 12 天后用钱 120 万，现金 80 万：现金缺口
- C004 风险测评 20 天后到期
- P08 的一位持有人签约 20 天，还没有回访
"""
import datetime as dt
import http.cookiejar
import json
import os
import sys
import urllib.request

BASE = os.environ.get("ALPHAHELM_URL", "http://127.0.0.1:8080")
PW = os.environ.get("ALPHAHELM_ADMIN_PASSWORD") or sys.exit("请设置 ALPHAHELM_ADMIN_PASSWORD")
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()), urllib.request.ProxyHandler({}))
today = dt.date.today()
d = lambda days: (today + dt.timedelta(days=days)).isoformat()


def call(method, path, body=None, ok_fail=False):
    req = urllib.request.Request(BASE + "/api" + path, method=method, data=json.dumps(body).encode() if body is not None else None, headers={"Content-Type": "application/json"})
    try:
        with opener.open(req) as r:
            return json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        msg = e.read().decode()
        if ok_fail:
            return None
        sys.exit(f"{method} {path} 失败：{e.code} {msg}")


call("POST", "/login", {"username": "admin", "password": PW})

# 客户（虚构）
clients = [
    ("C001", "王某（示例）", "个人", "C3", "P01", "R2"),
    ("C002", "陈某（示例）", "个人", "C4", "P02", "R3"),
    ("C003", "李某（示例）", "个人", "C4", "P03", "R3"),
    ("C004", "刘某（示例）", "个人", "C4", "P04", "R3"),
    ("C005", "赵氏家族办公室（示例）", "机构", "C5", "P05", "R4"),
    ("C006", "孙某（示例）", "个人", "C5", "P06", "R4"),
    ("C007", "周某（示例）", "个人", "C4", "P07", "R3"),
    ("C008", "吴某（示例）", "个人", "C4", "P08", "R3"),
    ("C009", "郑某（示例）", "个人", "C3", "P08", "R3"),
    ("C010", "冯某（示例）", "个人", "C4", "P08", "R3"),
]
for code, name, kind, lvl, _, _ in clients:
    call("POST", "/clients", {"code": code, "name": name, "kind": kind, "risk_level": lvl, "note": "示例数据"}, ok_fail=True)
    test_exp = d(20) if code == "C004" else d(300)
    for kind_, exp in [("风险测评", test_exp), ("资产证明", None), ("合同", None), ("双录", None), ("冷静期确认", None)]:
        call("POST", f"/clients/{code}/evidence", {"kind": kind_, "date": d(-40), "expires_on": exp, "ref": f"示例单据-{code}-{kind_}"})
    if code != "C009":
        call("POST", f"/clients/{code}/evidence", {"kind": "回访", "date": d(-10), "expires_on": None, "ref": "电话回访（示例）"})

# 产品风险等级
for _, _, _, _, p, r in clients:
    call("PUT", f"/products/{p}", {"risk_level": r})


def rule(i, t, level, plan="none", pct=None, note="", source="合同（示例）", **kw):
    p = {"kind": plan}
    if pct is not None:
        p["pct"] = str(pct)
    return {"id": i, "type": t, "level": level, "source": source, "plan": p, "plan_note": note, **kw}


base = lambda single, equity: [
    rule("single", "single_max", "确认", "trim", limit=str(single)),
    rule("equity", "equity_max", "确认", "trim", limit=str(equity)),
    rule("st", "forbid_st", "禁止", "sell_all", note="次一交易日内卖出"),
    rule("nav_warn", "nav_warn", "禁止", "equity_to", 50, "按流动性从高到低卖出", line="0.90"),
    rule("nav_stop", "nav_stop", "禁止", "sell_all", note="按合同止损条款处置", line="0.85"),
]
mandates = {
    "P01": base(35, 85) + [rule("ind", "industry_max", "确认", "trim", limit="40")],
    "P02": base(30, 90),
    "P03": base(30, 90),
    "P04": base(40, 90),
    "P05": [rule("single", "single_max", "禁止", "trim", limit="30", note="优先卖出涨幅最大的部分")] + base(30, 95)[1:],
    "P06": base(60, 95),
    "P07": base(70, 100) + [rule("bank", "industry_max", "确认", "trim", limit="60", industry="银行")],
    "P08": base(30, 90),
}
for p, rules in mandates.items():
    call("POST", f"/products/{p}/mandate", {"effective_on": d(-30), "clause": "合同第十二条（示例）", "rules": rules, "note": "按合同首次录入（示例）"})

# 目标与签约
for code, _, _, _, p, _ in clients:
    needs = [{"date": d(12), "amount": "1200000", "note": "购房（示例）"}] if code == "C006" else []
    obj = {"target_return": "6" if p in ("P01", "P02", "P03") else "10", "term_end": d(3 * 365), "max_drawdown": "10" if p == "P01" else "20", "cash_needs": needs, "dividend_pref": "现金"}
    call("POST", f"/products/{p}/objective", {"client": code, "objective": obj, "note": "签约时采集（示例）"})
    call("POST", f"/products/{p}/sign", {"client": code, "signed_on": d(-20) if code == "C009" else d(-60)}, ok_fail=True)

print("完成：10 位示例客户、8 份 Mandate、10 份目标与签约。")
