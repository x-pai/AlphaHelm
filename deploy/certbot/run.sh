#!/bin/sh
# 证书自动签发与续期（Let's Encrypt，HTTP-01 webroot 验证）。
# 没有证书：签发（失败 5 分钟后重试）；有证书：每 12 小时 certbot renew（到期前 30 天才真正续期）。
# nginx 每分钟检查证书文件，变化后自动重载。没有配置 DOMAIN 时什么都不做（纯 HTTP，适合内网）。
set -u
if [ -z "${DOMAIN:-}" ]; then
  echo "没有配置 DOMAIN：不签发证书，nginx 只提供 HTTP"
  while :; do sleep 86400; done
fi
: "${ACME_EMAIL:?请在 .env 里设置 ACME_EMAIL（证书到期提醒发到这个邮箱）}"
STAGING=""
[ "${ACME_STAGING:-0}" = "1" ] && STAGING="--staging" && echo "使用 Let's Encrypt 测试环境（证书不受浏览器信任，只用于验证流程）"
trap 'exit 0' TERM INT
while :; do
  if [ ! -f "/etc/letsencrypt/live/$DOMAIN/fullchain.pem" ]; then
    echo "$(date) 签发证书：$DOMAIN"
    if certbot certonly --webroot -w /var/www/certbot -d "$DOMAIN" --email "$ACME_EMAIL" --agree-tos --no-eff-email --non-interactive --keep-until-expiring $STAGING; then
      echo "$(date) 签发成功；nginx 会在 1 分钟内切换到 HTTPS"
      wait_s=43200
    else
      echo "$(date) 签发失败：检查域名是否解析到本机、80 端口是否能从公网访问；5 分钟后重试" >&2
      wait_s=300
    fi
  else
    certbot renew --webroot -w /var/www/certbot --quiet $STAGING && echo "$(date) 续期检查完成"
    wait_s=43200
  fi
  sleep "$wait_s" & wait $!
done
