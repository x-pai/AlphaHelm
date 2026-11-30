#!/usr/bin/env python3
"""第 3 阶段开发种子数据（全部虚构）：两个模型组合，示例产品跟随。

在 seed-phase2.py 之后运行：
    ALPHAHELM_ADMIN_PASSWORD=... python3 fixtures/seed-phase3.py
"""
import http.cookiejar
import json
import os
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
call("POST", "/models", {"code": "S1", "name": "红利低波（示例）", "note": "首版（示例）", "weights": {"600900.SH": "25", "601398.SH": "25", "600036.SH": "20", "601088.SH": "15"}})
call("POST", "/models", {"code": "S2", "name": "均衡成长（示例）", "note": "首版（示例）", "weights": {"000333.SZ": "25", "600519.SH": "15", "300760.SZ": "20", "000651.SZ": "15", "600276.SH": "15"}})
for p, m, locked in [("P01", "S1", []), ("P08", "S1", ["601088.SH"]), ("P02", "S2", []), ("P03", "S2", [])]:
    call("PUT", f"/products/{p}/model", {"model": m, "locked": locked, "excluded": []})
print("完成：模型 S1、S2；P01、P08 跟随 S1（P08 锁定 601088.SH），P02、P03 跟随 S2。")
