#!/bin/sh
# 外部看门狗：在另一台机器上用 cron 每分钟运行。服务端整个挂掉时，系统自己发不出预警，靠这个报警。
#   * * * * * ALPHAHELM_HEALTH_URL=https://helm.example.com/api/health DINGTALK_WEBHOOK=... /path/watchdog.sh
# 连续 2 次不健康才报警；恢复时再报一次。状态记在 /tmp/alphahelm-watchdog.state。
set -u
URL=${ALPHAHELM_HEALTH_URL:?请设置 ALPHAHELM_HEALTH_URL}
HOOK=${DINGTALK_WEBHOOK:?请设置 DINGTALK_WEBHOOK}
KW=${DINGTALK_KEYWORD:-Helm}
STATE=/tmp/alphahelm-watchdog.state
fails=$(cat "$STATE" 2>/dev/null || echo 0)
body=$(curl -fsS -m 10 "$URL" 2>&1); rc=$?
send() { curl -s -m 10 -H 'Content-Type: application/json' -d "{\"msgtype\":\"text\",\"text\":{\"content\":\"【$KW】$1\"}}" "$HOOK" >/dev/null; }
if [ $rc -eq 0 ]; then
  [ "$fails" -ge 2 ] && send "AlphaHelm 服务端已恢复：$body"
  echo 0 > "$STATE"
else
  fails=$((fails + 1)); echo "$fails" > "$STATE"
  [ "$fails" -eq 2 ] && send "AlphaHelm 服务端不健康或连不上（连续 2 次）：$body"
fi
