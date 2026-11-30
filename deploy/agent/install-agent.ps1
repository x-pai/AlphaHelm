# 在交易机（Windows）上安装 AlphaHelm C 端：开机自动启动，退出后 1 分钟内自动重启。
# 用法（管理员 PowerShell）：
#   .\install-agent.ps1 -Dir C:\AlphaHelm -Token <服务端新建 C 端时显示的令牌>
# 目录里需要：alphahelm-agent.exe、agent.toml（照 agent.example.toml 填写）
param(
  [Parameter(Mandatory=$true)][string]$Dir,
  [Parameter(Mandatory=$true)][string]$Token
)
$ErrorActionPreference = "Stop"
$exe = Join-Path $Dir "alphahelm-agent.exe"
$cfg = Join-Path $Dir "agent.toml"
if (-not (Test-Path $exe)) { throw "找不到 $exe" }
if (-not (Test-Path $cfg)) { throw "找不到 $cfg（照 agent.example.toml 填写）" }

# 令牌写入只有本机管理员和 SYSTEM 能读的文件
$tokenFile = Join-Path $Dir "agent.token"
Set-Content -Path $tokenFile -Value $Token -NoNewline -Encoding ascii
icacls $tokenFile /inheritance:r /grant:r "SYSTEM:R" "Administrators:R" | Out-Null

# 启动脚本：读令牌 → 运行 C 端；日志写到 logs\
$run = Join-Path $Dir "run-agent.cmd"
@"
@echo off
cd /d "$Dir"
if not exist logs mkdir logs
set /p ALPHAHELM_AGENT_TOKEN=<agent.token
"$exe" run --config "$cfg" >> logs\agent.log 2>&1
"@ | Set-Content -Path $run -Encoding ascii

$action  = New-ScheduledTaskAction -Execute "cmd.exe" -Argument "/c `"$run`""
$trigger = New-ScheduledTaskTrigger -AtStartup
$settings = New-ScheduledTaskSettingsSet -RestartCount 9999 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit ([TimeSpan]::Zero) -StartWhenAvailable
Register-ScheduledTask -TaskName "AlphaHelm C 端" -Action $action -Trigger $trigger -Settings $settings -User "SYSTEM" -RunLevel Highest -Force | Out-Null
Start-ScheduledTask -TaskName "AlphaHelm C 端"
Write-Host "已安装并启动：计划任务「AlphaHelm C 端」。日志：$Dir\logs\agent.log"
Write-Host "检查：服务端「设置 → C 端」里应显示在线；卸载：Unregister-ScheduledTask -TaskName 'AlphaHelm C 端'"
