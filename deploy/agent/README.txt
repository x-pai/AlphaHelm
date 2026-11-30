AlphaHelm C 端（Windows 交易机）

1. 在服务端「设置 → C 端」新建，记下编号和令牌（令牌只显示一次）。
2. 把本目录的文件放到交易机，如 C:\AlphaHelm\：alphahelm-agent.exe、install-agent.ps1。
3. 照 agent.example.toml 写 agent.toml（编号、服务端地址、接口桥地址、资金账号）。
4. 管理员 PowerShell：
     powershell -ExecutionPolicy Bypass -File .\install-agent.ps1 -Dir C:\AlphaHelm -Token 令牌
5. 服务端「设置 → C 端」应显示在线；能力自检通过；委托页有数据。

说明
- 通达信要先登录交易账户；接口桥地址一般是 http://127.0.0.1:17710/。
- C 端不会调用 query_history_trade（实测会卡死接口桥）。
- 下单一律 notify=1：通达信会弹出确认框，由交易员确认。
- 日志在 logs\agent.log；令牌在 agent.token（只有管理员和 SYSTEM 能读）。
