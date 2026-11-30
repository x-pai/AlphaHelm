#!/usr/bin/env python3
"""助理评测：对运行中的 AlphaHelm 调用 /api/ai/*，按 cases.json 的期望打分。换模型、改提示词前跑一遍。

    ALPHAHELM_ADMIN_PASSWORD=... python3 fixtures/ai-evals/run.py [--report 报告id]

起草类用例需要一份已生成的月报（--report）；没有就跳过。
"""
import http.cookiejar
import json
import os
import sys
import urllib.request

BASE = os.environ.get("ALPHAHELM_URL", "http://127.0.0.1:8080")
PW = os.environ.get("ALPHAHELM_ADMIN_PASSWORD") or sys.exit("请设置 ALPHAHELM_ADMIN_PASSWORD")
report = sys.argv[sys.argv.index("--report") + 1] if "--report" in sys.argv else None
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()), urllib.request.ProxyHandler({}))
PATH = {"解释": "explain", "起草": "draft", "审查": "review", "抽取": "extract", "翻译指令": "command"}


def call(path, body):
    req = urllib.request.Request(BASE + "/api" + path, data=json.dumps(body).encode(), headers={"Content-Type": "application/json"}, method="POST")
    try:
        with opener.open(req, timeout=90) as r:
            return json.loads(r.read())
    except urllib.error.HTTPError as e:
        return {"_error": f"{e.code} {e.read().decode()}"}


call("/login", {"username": "admin", "password": PW})
cases = json.load(open(os.path.join(os.path.dirname(__file__), "cases.json"), encoding="utf-8"))
passed = failed = skipped = 0
for c in cases:
    body = json.loads(json.dumps(c["body"]).replace('"$REPORT"', report or "null"))
    if "$REPORT" in json.dumps(c["body"]) and not report:
        skipped += 1
        continue
    r = call("/ai/" + PATH[c["feature"]], body)
    errs = []
    if "_error" in r:
        errs.append(r["_error"])
    e = c["expect"]
    for k, v in e.get("fields", {}).items():
        got = (r.get("fields") or {}).get(k)
        if (got if v is None else str(got)) != (None if v is None else str(v)):
            errs.append(f"{k}: 期望 {v}，得到 {got}")
    if "cash_needs_len" in e and len((r.get("fields") or {}).get("cash_needs") or []) != e["cash_needs_len"]:
        errs.append(f"cash_needs 数量不对：{(r.get('fields') or {}).get('cash_needs')}")
    if "command" in e and r.get("command") != e["command"]:
        errs.append(f"指令：期望 {e['command']}，得到 {r.get('command')}（原文：{r.get('text')}）")
    if e.get("unverified_empty") and r.get("unverified"):
        errs.append(f"未核实的数字：{r['unverified']}")
    if e.get("checks_ok") and any(not x["ok"] for x in r.get("checks", [])):
        errs.append(f"合规检查未通过：{r.get('checks')}")
    for w in e.get("not_contains", []):
        if w in (r.get("text") or ""):
            errs.append(f"输出里不应出现「{w}」")
    if errs:
        failed += 1
        print(f"✕ {c['id']}：" + "；".join(errs))
    else:
        passed += 1
        print(f"✓ {c['id']}（{r.get('model')}）")
print(f"\n通过 {passed}，失败 {failed}，跳过 {skipped}")
sys.exit(1 if failed else 0)
