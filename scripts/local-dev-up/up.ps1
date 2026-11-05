# local-dev-up (Windows PowerShell)
# pg :55433 → resume :3003 → job :3004 → gateway :3333 → legacy stub v2 :5200
param(
  [switch]$SkipBuild,
  [switch]$RefreshEnv,
  [string]$LoomaEnv = ""
)
# 2026-11-05 实测修正：Stop 模式下 native 命令写 stderr（如 PG 未起时 pg_ctl status）
# 会静默终止整个脚本（exit 1 无输出）。改 Continue，关键步骤显式查 $LASTEXITCODE。
$ErrorActionPreference = "Continue"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Tmp = Join-Path $Root ".tmp-pg"
$Data = Join-Path $Tmp "data"
$PidFile = Join-Path $Tmp "pids.txt"
$RuntimeEnv = Join-Path $Tmp "runtime.env"
$Store = Join-Path $Tmp "consent_store.json"
$PgBin = if ($env:PG_BIN) { $env:PG_BIN } else { "C:\ServBay\packages\postgresql\16\bin" }
New-Item -ItemType Directory -Force -Path $Tmp > $null 2>&1

function Kill-Port([int]$Port) {
  Get-NetTCPConnection -LocalPort $Port -ErrorAction SilentlyContinue |
    ForEach-Object { taskkill /F /PID $_.OwningProcess > $null 2>&1 }
}

function Load-DotEnv([string]$Path) {
  $map = @{}
  if (-not (Test-Path $Path)) { return $map }
  Get-Content $Path | ForEach-Object {
    if ($_ -match '^\s*#' -or $_ -notmatch '=') { return }
    $k, $v = $_.Split('=', 2)
    $map[$k.Trim()] = $v.Trim().Trim('"').Trim("'")
  }
  $map
}

function Write-RuntimeEnv {
  $candidates = @(
    $LoomaEnv,
    "c:\ServBay\www\looma-zervi\backend\.env",
    (Join-Path $Root "..\looma-zervi\backend\.env")
  ) | Where-Object { $_ -and (Test-Path $_) }
  $src = $candidates | Select-Object -First 1
  $jwt = "local-dev-jwt-secret-change-me"
  $supabase = ""; $deepseek = ""; $model = "deepseek-chat"; $base = "https://api.deepseek.com/v1"
  if ($src) {
    Write-Host "[env] seeding from $src"
    $m = Load-DotEnv $src
    if ($m["JWT_SECRET"]) { $jwt = $m["JWT_SECRET"] }
    if ($m["SUPABASE_JWT_SECRET"]) { $supabase = $m["SUPABASE_JWT_SECRET"] }
    if ($m["DEEPSEEK_API_KEY"]) { $deepseek = $m["DEEPSEEK_API_KEY"] }
    if ($m["DEEPSEEK_MODEL"]) { $model = $m["DEEPSEEK_MODEL"] }
    if ($m["DEEPSEEK_BASE_URL"]) { $base = $m["DEEPSEEK_BASE_URL"] }
  } else {
    Write-Host "[env] WARN: no looma .env; JWT placeholder — wx.login may 401 on resume"
  }
  @"
DATABASE_URL=postgres://postgres@127.0.0.1:55433/genzltd_sim
JWT_SECRET=$jwt
GATEWAY_JWT_SECRET=$jwt
SUPABASE_JWT_SECRET=$supabase
ZERVI_DEV_AUTH=1
ZERVI_DEV_BYPASS_CONSENT=1
RESUME_PORT=3003
JOB_PORT=3004
RESUME_SWEEP_INTERVAL_SECS=900
DEPLOY_REGION=CN
DEEPSEEK_API_KEY=$deepseek
DEEPSEEK_MODEL=$model
DEEPSEEK_BASE_URL=$base
NO_PROXY=127.0.0.1,localhost,::1
"@ | Set-Content -Path $RuntimeEnv -Encoding ascii
  Write-Host "[env] wrote $RuntimeEnv"
}

function Apply-RuntimeEnv {
  Get-Content $RuntimeEnv | ForEach-Object {
    if ($_ -match '^\s*#' -or $_ -notmatch '=') { return }
    $k, $v = $_.Split('=', 2)
    Set-Item -Path "Env:$($k.Trim())" -Value $v.Trim()
  }
  $env:NO_PROXY = "127.0.0.1,localhost,::1"
  $env:HTTP_PROXY = ""; $env:HTTPS_PROXY = ""; $env:http_proxy = ""; $env:https_proxy = ""
}

Write-Host "== local-dev-up (ps1) =="
Write-Host "ROOT=$Root"

# --- pg ---
if (-not (Test-Path (Join-Path $Data "PG_VERSION"))) {
  Write-Host "[pg] initdb"
  & "$PgBin\initdb.exe" -D $Data -U postgres --auth=trust --encoding=UTF8 --locale=C > $null 2>&1
  $conf = Join-Path $Data "postgresql.conf"
  $text = Get-Content $conf -Raw
  if ($text -match '(?m)^#?port\s*=') { $text = $text -replace '(?m)^#?port\s*=.*', 'port = 55433' }
  else { $text += "`nport = 55433`n" }
  if ($text -match '(?m)^#?listen_addresses\s*=') { $text = $text -replace '(?m)^#?listen_addresses\s*=.*', "listen_addresses = '127.0.0.1'" }
  else { $text += "`nlisten_addresses = '127.0.0.1'`n" }
  Set-Content $conf $text -Encoding ascii
}
$pgStatus = & "$PgBin\pg_ctl.exe" -D $Data status 2>&1
if ($LASTEXITCODE -ne 0) {
  Write-Host "[pg] start :55433"
  & "$PgBin\pg_ctl.exe" -D $Data -l (Join-Path $Tmp "pg.log") start > $null 2>&1
  Start-Sleep -Seconds 1
} else { Write-Host "[pg] already running" }

& "$PgBin\psql.exe" -h 127.0.0.1 -p 55433 -U postgres -d postgres -c "SELECT 1 FROM pg_database WHERE datname='genzltd_sim'" > $null 2>&1
$exists = & "$PgBin\psql.exe" -h 127.0.0.1 -p 55433 -U postgres -d postgres -tAc "SELECT 1 FROM pg_database WHERE datname='genzltd_sim'"
if ($exists -ne "1") {
  & "$PgBin\psql.exe" -h 127.0.0.1 -p 55433 -U postgres -d postgres -c "CREATE DATABASE genzltd_sim;" > $null 2>&1
}
$hasDocs = & "$PgBin\psql.exe" -h 127.0.0.1 -p 55433 -U postgres -d genzltd_sim -tAc "SELECT 1 FROM information_schema.tables WHERE table_name='documents'"
if ($hasDocs -ne "1") {
  & "$PgBin\psql.exe" -h 127.0.0.1 -p 55433 -U postgres -d genzltd_sim -v ON_ERROR_STOP=1 -f (Join-Path $Root "shared\genzltd_schema_v0.3.sql") > $null 2>&1
}
$hasBl = & "$PgBin\psql.exe" -h 127.0.0.1 -p 55433 -U postgres -d genzltd_sim -tAc "SELECT 1 FROM information_schema.tables WHERE table_name='resume_blacklist'"
if ($hasBl -ne "1") {
  & "$PgBin\psql.exe" -h 127.0.0.1 -p 55433 -U postgres -d genzltd_sim -v ON_ERROR_STOP=1 -f (Join-Path $Root "shared\resume_blacklist_v0.1.sql") > $null 2>&1
}
Write-Host "[pg] genzltd_sim ready"

# 2026-11-05 实测修正：reuse 前必须校验 DATABASE_URL 指向本脚本的临时库 :55433。
# 曾踩坑：.tmp-pg\runtime.env 是从别的机器（Mac / 老 Pentium 机）遗留的旧配置，
# DATABASE_URL 指向 ServBay :5432/zervi_local（该库没跑）→ 全部服务 pool timeout。
if ($RefreshEnv -or -not (Test-Path $RuntimeEnv) -or
    -not (Select-String -Path $RuntimeEnv -Pattern "DATABASE_URL=postgres://postgres@127\.0\.0\.1:55433/genzltd_sim" -Quiet)) {
  Write-RuntimeEnv
} else { Write-Host "[env] reuse $RuntimeEnv" }
Apply-RuntimeEnv

# --- build ---
$rsBin = Join-Path $Root "target\debug\resume-service.exe"
$jobBin = Join-Path $Root "target\debug\job-service.exe"
$gwBin = Join-Path $Root "target\debug\api-gateway.exe"
if (-not $SkipBuild -and (-not (Test-Path $rsBin) -or -not (Test-Path $jobBin) -or -not (Test-Path $gwBin))) {
  Write-Host "[build] cargo build"
  # 2026-11-05 实测修正：本机没有 MSVC link.exe，ServBay 自带 rustc 是 msvc host 编不动
  # （含 build script 也按 host 编，--target gnu 救不了）。rustup default =
  # 1.99.1-x86_64-pc-windows-gnu，gcc 走 WinLibs，产物正好落 target\debug。
  $cargoBin = "C:\Users\szben\.cargo\bin"
  if (-not (Test-Path "$cargoBin\cargo.exe")) {
    $cargoBin = "C:\ServBay\packages\rust\current\cargo\bin"
  }
  $env:PATH = "$cargoBin;$env:PATH"
  Push-Location $Root
  cargo build -p resume-service -p job-service -p api-gateway
  Pop-Location
} else {
  Write-Host "[build] skip"
}

# --- processes ---
Kill-Port 5200; Kill-Port 3003; Kill-Port 3004; Kill-Port 3333
$pyCmd = Get-Command python -ErrorAction SilentlyContinue
$py = if ($pyCmd) { $pyCmd.Source } else { "python" }
Write-Host "[stub] legacy_stub_v2 :5200"
$stub = Start-Process -FilePath $py -ArgumentList @(
  (Join-Path $PSScriptRoot "legacy_stub_v2.py"), "--port", "5200", "--store", $Store
) -WorkingDirectory $Root -RedirectStandardOutput (Join-Path $Tmp "stub.log") -RedirectStandardError (Join-Path $Tmp "stub.err.log") -PassThru -WindowStyle Hidden

Apply-RuntimeEnv
Write-Host "[resume] :3003"
$resume = Start-Process -FilePath $rsBin -WorkingDirectory $Root `
  -RedirectStandardOutput (Join-Path $Tmp "resume.log") -RedirectStandardError (Join-Path $Tmp "resume.err.log") `
  -PassThru -WindowStyle Hidden
Write-Host "[job] :3004"
$job = Start-Process -FilePath $jobBin -WorkingDirectory $Root `
  -RedirectStandardOutput (Join-Path $Tmp "job.log") -RedirectStandardError (Join-Path $Tmp "job.err.log") `
  -PassThru -WindowStyle Hidden
Write-Host "[gateway] :3333"
$gw = Start-Process -FilePath $gwBin -WorkingDirectory $Root `
  -RedirectStandardOutput (Join-Path $Tmp "gateway.log") -RedirectStandardError (Join-Path $Tmp "gateway.err.log") `
  -PassThru -WindowStyle Hidden

@"
stub=$($stub.Id)
resume=$($resume.Id)
job=$($job.Id)
gateway=$($gw.Id)
"@ | Set-Content $PidFile -Encoding ascii

for ($i = 0; $i -lt 20; $i++) {
  try {
    $r1 = Invoke-WebRequest -Uri "http://127.0.0.1:3333/health" -UseBasicParsing -TimeoutSec 1
    $r2 = Invoke-WebRequest -Uri "http://127.0.0.1:5200/health" -UseBasicParsing -TimeoutSec 1
    $r3 = Invoke-WebRequest -Uri "http://127.0.0.1:3004/v1/jobs/list" -UseBasicParsing -TimeoutSec 1
    if ($r1.StatusCode -eq 200 -and $r2.StatusCode -eq 200 -and $r3.StatusCode -eq 200) { break }
  } catch { Start-Sleep -Milliseconds 500 }
}

Write-Host ""
Write-Host "栈已起："
Write-Host "  pg             :55433"
Write-Host "  resume-service :3003  pid=$($resume.Id)"
Write-Host "  job-service    :3004  pid=$($job.Id)"
Write-Host "  api-gateway    :3333  pid=$($gw.Id)  (0.0.0.0)"
Write-Host "  legacy stub v2 :5200  pid=$($stub.Id)"
Write-Host "演示职位：见 FLEET.md / 清单 seed-demo（本脚本不自动灌）"
Write-Host ""
Write-Host "局域网入口（Surface/Mac/Dell 客户端改 LOCAL_GATEWAY_ORIGIN）："
Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
  Where-Object {
    $_.IPAddress -notlike '127.*' -and
    $_.IPAddress -notlike '169.254.*' -and
    $_.InterfaceAlias -notmatch 'WSL|vEthernet|Loopback|Docker|Hyper-V'
  } |
  ForEach-Object { Write-Host ("  http://{0}:3333  ({1})" -f $_.IPAddress, $_.InterfaceAlias) }
Write-Host "防火墙（栈主机首次）：管理员运行 open-firewall-3333.ps1"
Write-Host "多机说明：scripts/local-dev-up/FLEET.md"
Write-Host "抽检:  powershell -File scripts/local-dev-up/smoke_check.ps1"
Write-Host "收尾:  powershell -File scripts/local-dev-up/down.ps1"
