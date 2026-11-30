#!/usr/bin/env bash
# 开发环境种子数据：3 台 C 端、8 只示例产品（全部虚构）。
# 用法：服务端已启动、管理员密码已设置后运行
#   ALPHAHELM_ADMIN_PASSWORD=... ./fixtures/seed-dev.sh
# C 端令牌写入 .dev/agents.env（已在 .gitignore 中），不进仓库。
set -euo pipefail
BASE=${ALPHAHELM_URL:-http://127.0.0.1:8080}
PW=${ALPHAHELM_ADMIN_PASSWORD:?请设置 ALPHAHELM_ADMIN_PASSWORD}
JAR=$(mktemp)
trap 'rm -f "$JAR"' EXIT
mkdir -p .dev

curl -sf -c "$JAR" -H 'Content-Type: application/json' -d "{\"username\":\"admin\",\"password\":\"$PW\"}" "$BASE/api/login" >/dev/null
post() { curl -sf -b "$JAR" -H 'Content-Type: application/json' -d "$2" "$BASE$1"; }

: > .dev/agents.env
for a in "TRD-01:交易机 A" "TRD-02:交易机 B" "TRD-03:交易机 C"; do
  code=${a%%:*}; name=${a#*:}
  tok=$(post /api/agents "{\"code\":\"$code\",\"name\":\"$name\"}" | python3 -c 'import sys,json;print(json.load(sys.stdin)["token"])')
  echo "${code//-/_}_TOKEN=$tok" >> .dev/agents.env
done

while IFS='|' read -r code name kind holder acct agent units; do
  post /api/products "{\"code\":\"$code\",\"name\":\"$name\",\"kind\":\"$kind\",\"holder\":\"$holder\",\"custodian\":\"示例托管行A\",\"fund_account\":\"$acct\",\"agent_code\":\"$agent\",\"units\":\"$units\"}" >/dev/null
done <<'EOF'
P01|示例稳健1号|一对一|王某（示例）|880010000101|TRD-01|17300000
P02|示例均衡2号|一对一|陈某（示例）|880010000102|TRD-01|8000000
P03|示例均衡3号|一对一|李某（示例）|880010000103|TRD-01|10000000
P04|示例均衡4号|一对一|刘某（示例）|880030000104|TRD-03|6000000
P05|示例进取5号|一对一|赵氏家族办公室（示例）|880020000105|TRD-02|30000000
P06|示例进取6号|一对一|孙某（示例）|880020000106|TRD-02|8000000
P07|示例定制7号|一对一|周某（示例）|880030000107|TRD-03|11000000
P08|示例多人8号|多人|3 位持有人（示例）|880010000108|TRD-01|20000000
EOF

for u in "trader:交易员小林:交易员" "risk:风控老周:风控" "ops:运营小陈:运营"; do
  IFS=: read -r un dn role <<<"$u"
  post /api/users "{\"username\":\"$un\",\"display_name\":\"$dn\",\"role\":\"$role\",\"password\":\"$PW\"}" >/dev/null || true
done
echo "完成：C 端令牌已写入 .dev/agents.env；另建了 trader、risk、ops 三个账号（密码同管理员）。"
