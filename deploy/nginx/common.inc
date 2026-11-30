# 反向代理到服务端（容器网络内的 server:8080）。被 http / https 两个模板共用。
client_max_body_size 10m;   # 上传估值表

# C 端 WebSocket：必须带 Upgrade 头；超时远长于心跳（5 秒）
location /agent/ws {
    proxy_pass http://server:8080;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
}

# 浏览器实时刷新（Server-Sent Events）：关闭缓冲，否则页面不会实时更新
location /api/events {
    proxy_pass http://server:8080;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_set_header Host $host;
    proxy_buffering off;
    proxy_cache off;
    proxy_read_timeout 3600s;
}

location / {
    proxy_pass http://server:8080;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
}
