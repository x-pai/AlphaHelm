#!/bin/sh
# 每天 BACKUP_AT（默认 18:30，日终之后）用 pg_dump 备份一次，保留 BACKUP_KEEP_DAYS 天。
# 恢复：gunzip -c backups/alphahelm-YYYYMMDD.sql.gz | docker compose -f docker-compose.prod.yml exec -T db psql -U alphahelm -d alphahelm
set -eu
echo "备份服务启动：每天 ${BACKUP_AT} 备份，保留 ${BACKUP_KEEP_DAYS} 天"
last=""
while true; do
  now=$(date +%H:%M); day=$(date +%Y%m%d)
  if [ "$now" = "$BACKUP_AT" ] && [ "$last" != "$day" ]; then
    f="/backups/alphahelm-${day}.sql.gz"
    if pg_dump -h db -U alphahelm -d alphahelm | gzip > "$f.tmp"; then
      mv "$f.tmp" "$f"; echo "$(date) 已备份 $f"
    else
      rm -f "$f.tmp"; echo "$(date) 备份失败" >&2
    fi
    find /backups -name 'alphahelm-*.sql.gz' -mtime +"$BACKUP_KEEP_DAYS" -delete
    last="$day"
  fi
  sleep 30
done
