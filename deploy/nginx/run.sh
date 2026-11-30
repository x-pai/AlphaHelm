#!/bin/sh
# nginx 入口：按证书是否存在选择 HTTP 或 HTTPS 配置；每分钟检查一次，证书出现或更新（续期）后平滑重载。
set -eu
CERT="/etc/letsencrypt/live/${DOMAIN:-_}/fullchain.pem"
OUT=/etc/nginx/conf.d/default.conf

render() {
  if [ -n "${DOMAIN:-}" ] && [ -f "$CERT" ]; then tpl=https; else tpl=http; fi
  DOMAIN=${DOMAIN:-_} envsubst '${DOMAIN}' < "/etc/nginx/alphahelm/$tpl.conf.template" > "$OUT.new"
  if ! cmp -s "$OUT.new" "$OUT" 2>/dev/null; then mv "$OUT.new" "$OUT"; echo "nginx 配置：$tpl"; return 0; fi
  rm -f "$OUT.new"; return 1
}

stamp() { stat -L -c '%Y %s' "$CERT" 2>/dev/null || echo none; }

rm -f /etc/nginx/conf.d/*.conf
render || true
nginx -t
nginx -g 'daemon off;' &
pid=$!
last=$(stamp)
trap 'kill -TERM $pid; wait $pid; exit 0' TERM INT
while kill -0 $pid 2>/dev/null; do
  sleep 60 & wait $!
  now=$(stamp)
  if render || [ "$now" != "$last" ]; then
    if nginx -t 2>/dev/null; then nginx -s reload && echo "$(date) 已重载（证书或配置变化）"; fi
    last=$now
  fi
done
