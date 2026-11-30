#!/usr/bin/env python3
"""第 4 阶段开发种子数据（全部虚构）：费率、认购记录、P01 的一组周度托管估值表（用于看净值走势和收益）。

在 seed-phase3.py 之后运行：
    ALPHAHELM_ADMIN_PASSWORD=... python3 fixtures/seed-phase4.py
"""
import base64
import datetime as dt
import http.cookiejar
import json
import os
import random
import sys
import urllib.request

BASE = os.environ.get("ALPHAHELM_URL", "http://127.0.0.1:8080")
PW = os.environ.get("ALPHAHELM_ADMIN_PASSWORD") or sys.exit("请设置 ALPHAHELM_ADMIN_PASSWORD")
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()), urllib.request.ProxyHandler({}))


def call(method, path, body=None):
    req = urllib.request.Request(BASE + "/api" + path, method=method, data=json.dumps(body).encode() if body is not None else None, headers={"Content-Type": "application/json"})
    try:
        with opener.open(req) as r:
            return json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        sys.exit(f"{method} {path} 失败：{e.code} {e.read().decode()}")


call("POST", "/login", {"username": "admin", "password": PW})
units = {"P01": 17300000, "P02": 8000000, "P03": 10000000, "P04": 6000000, "P05": 30000000, "P06": 8000000, "P07": 11000000}
clients = {"P01": "C001", "P02": "C002", "P03": "C003", "P04": "C004", "P05": "C005", "P06": "C006", "P07": "C007"}
for p, u in units.items():
    call("POST", f"/products/{p}/fees", {"mgmt_rate": "0.015", "custody_rate": "0.0005", "perf_rate": "0.2", "perf_months": [6, 12], "note": "示例费率"})
    call("POST", f"/products/{p}/flows", {"client": clients[p], "kind": "认购", "confirm_on": "2025-12-01", "units": str(u), "amount": str(u), "nav": "1.0000", "ref": "示例认购"})
# P08 多人：三位持有人
for c, u in [("C008", 8000000), ("C009", 6000000), ("C010", 6000000)]:
    call("POST", "/products/P08/fees", {"mgmt_rate": "0.015", "custody_rate": "0.0005", "perf_rate": "0.2", "perf_months": [12], "note": "示例费率"}) if c == "C008" else None
    call("POST", "/products/P08/flows", {"client": c, "kind": "认购", "confirm_on": "2025-12-01", "units": str(u), "amount": str(u), "nav": "1.0000", "ref": "示例认购"})

# P01：过去 26 周的托管估值表（净值随机游走，虚构）
random.seed(20261127)
nav = 1.0
d = dt.date(2026, 5, 29)
for _ in range(26):
    nav = max(0.8, nav * (1 + random.gauss(-0.001, 0.012)))
    n = round(nav, 4)
    net = round(n * units["P01"], 2)
    csv = f"示例稳健1号私募证券投资基金估值表（示例）\n估值日期：{d.isoformat()}\n科目代码,科目名称,数量,单位成本,成本-本币,市值-本币\n1002,银行存款,,,{net*0.2:.2f},{net*0.2:.2f}\n11020101601398,工商银行,800000,,,{net*0.8:.2f}\n,资产净值,,,,{net}\n,实收资本,{units['P01']},,,{units['P01']}\n,今日单位净值,,,,{n}\n"
    call("POST", "/products/P01/valuation", {"file_name": f"示例估值表-P01-{d:%Y%m%d}.csv", "content": base64.b64encode(csv.encode()).decode(), "confirm": True})
    d += dt.timedelta(days=7)
print("完成：8 只产品的费率与认购；P01 导入 26 份周度估值表。")
