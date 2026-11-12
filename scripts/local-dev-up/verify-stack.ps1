#Requires -Version 5.1
<#
  verify-stack.ps1 -- full-stack acceptance for the local integration stack.

  Tracked in scripts/local-dev-up/ on purpose: any of the five machines can clone and
  re-run the same acceptance surface (see TEST-IDENTITY.md for the roster and the
  per-machine roles). Read-only: logins + GET probes only, no claim / create / join /
  upload calls.

  Why pure ASCII: Windows PowerShell 5.1 decodes a .ps1 without a BOM as ANSI/GBK, so
  CJK text inside a string literal eats the closing quote and the whole file fails to
  parse. Keep this file ASCII-only (or add a BOM) if you edit it.

  Sections:
    0  pick base          -Base, else config.ts LOCAL_GATEWAY_ORIGIN, else known hosts
    1  sync remotes       git fetch --all --prune on both repos + ahead/behind
    2  guard tests        jest: devtools-session-guard + dev-roster only
                          (NOT the full suite: config.ts is in local-test state, so
                           config.test.ts fails by design)
    3  looma health       GET :5200/health (SQLite looma.db rides along, no db process)
    4  roster login       POST /v1/auth/login x4 -> JWT sub / user.id / tier / iss
    5  flexjob phone      POST /api/v1/auth/login/password (13800001001 -> ...0001,
                          13800001003 -> ...0003) + flexjob business faces
    6  business faces     resume:3003 / job:3004 / application:3005 / company:3010
    7  authz negatives    free->admin 403, admin->admin 200, no token 401/403
    8  known gaps         :3007 upload not running -> GET /api/v1/upload/* == 502
    9  miniprogram cfg    config.ts origin vs the base that actually answered
   10  report             <repodir>\.tmp-pg\roles\stack-<yyyyMMdd-HHmm>.md, exit 0/1

  Requirements (on a fresh machine):
    - Windows PowerShell 5.1+ (same file parses and runs under pwsh 7)
    - git on PATH                          (section 1; skip with -SkipSync)
    - node + npx + installed deps          (section 2; skip with -SkipTests)
    - the stack up on the stack host: gateway :3333, looma :5200, and the services on
      3003/3004/3005/3006/3008/3010; roster seeded per TEST-IDENTITY.md
    - planetx-miniprogram cloned next to this repo, or pass -Miniprogram <path>

  Usage:
    powershell -ExecutionPolicy Bypass -File .\verify-stack.ps1
    powershell -ExecutionPolicy Bypass -File .\verify-stack.ps1 -Base http://192.168.3.96:3333
    powershell -ExecutionPolicy Bypass -File .\verify-stack.ps1 -SkipSync -SkipTests
    powershell -ExecutionPolicy Bypass -File .\verify-stack.ps1 -Miniprogram D:\src\planetx-miniprogram
#>
[CmdletBinding()]
param(
  [string]$Base = "",
  [string]$Password = "looma123",
  [string]$ZerviRust = "",
  [string]$Miniprogram = "",
  [string]$ReportDir = "",
  [switch]$SkipSync,
  [switch]$SkipTests,
  [switch]$SkipLooma
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$env:NO_PROXY = "127.0.0.1,localhost,::1,.local"

# Repo roots without hard-coded machine layouts: $PSScriptRoot is <repo>\scripts\local-dev-up,
# so the repo root is two levels up, and planetx-miniprogram is normally its sibling.
$RepoRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
if (-not $ZerviRust) { $ZerviRust = $RepoRoot }
if (-not $Miniprogram) {
  $sibling = Join-Path (Split-Path $RepoRoot -Parent) "planetx-miniprogram"
  if (Test-Path (Join-Path $sibling "package.json")) { $Miniprogram = $sibling }
  elseif (Test-Path "C:\ServBay\www\planetx-miniprogram\package.json") { $Miniprogram = "C:\ServBay\www\planetx-miniprogram" }
  else { $Miniprogram = $sibling }
}
# Reports are runtime artifacts, so they default into the gitignored local-dev dir.
if (-not $ReportDir) { $ReportDir = Join-Path $ZerviRust ".tmp-pg\roles" }
if (-not (Test-Path $ReportDir)) { New-Item -ItemType Directory -Path $ReportDir -Force | Out-Null }

$script:Pass = 0
$script:Fail = 0
$script:Info = 0
$script:Rows = @()
$script:Notes = @()
$script:Last = $null

function Ok($m)   { Write-Host ("  [ok]   " + $m); $script:Pass++ }
function Bad($m)  { Write-Host ("  [FAIL] " + $m) -ForegroundColor Red; $script:Fail++ }
function Inf($m)  { Write-Host ("  [info] " + $m); $script:Info++ }
function Sec($m)  { Write-Host ""; Write-Host ("== " + $m + " ==") -ForegroundColor Cyan }
function Short([string]$s, [int]$n = 120) {
  if (-not $s) { return "" }
  $s = $s.Replace("`r", " ").Replace("`n", " ")
  if ($s.Length -gt $n) { return $s.Substring(0, $n) + "..." }
  return $s
}
function Req([string]$Method, [string]$Url, [string]$Token = "", $Body = $null) {
  $headers = @{ Accept = "application/json" }
  if ($Token) { $headers.Authorization = "Bearer $Token" }
  $params = @{ Uri = $Url; Method = $Method; Headers = $headers; UseBasicParsing = $true; TimeoutSec = 20 }
  if ($null -ne $Body) {
    $params.ContentType = "application/json; charset=utf-8"
    $params.Body = [Text.Encoding]::UTF8.GetBytes(($Body | ConvertTo-Json -Compress -Depth 8))
  }
  try {
    $resp = Invoke-WebRequest @params
    $raw = $resp.Content
    if ($raw -is [byte[]]) { $raw = [Text.Encoding]::UTF8.GetString($raw) }
    return @{ Code = [int]$resp.StatusCode; Body = [string]$raw }
  } catch {
    $r = $_.Exception.Response
    if ($r) {
      $msg = $_.ErrorDetails.Message
      if (-not $msg) {
        try {
          $reader = New-Object System.IO.StreamReader($r.GetResponseStream())
          $msg = $reader.ReadToEnd()
        } catch { $msg = "" }
      }
      return @{ Code = [int]$r.StatusCode; Body = [string]$msg }
    }
    return @{ Code = 0; Body = "$($_.Exception.Message)" }
  }
}

function JwtPayload([string]$Jwt) {
  if (-not $Jwt) { return $null }
  $parts = $Jwt.Split(".")
  if ($parts.Length -lt 2) { return $null }
  $p = $parts[1].Replace("-", "+").Replace("_", "/")
  switch ($p.Length % 4) { 1 { $p += "===" } 2 { $p += "==" } 3 { $p += "=" } }
  try { return ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($p)) | ConvertFrom-Json) }
  catch { return $null }
}

function Check([string]$Face, [string]$Method, [string]$Url, [int[]]$Expect, [string]$Token = "", [string]$Note = "") {
  $r = Req $Method $Url $Token
  $ok = $Expect -contains $r.Code
  $path = ($Url -replace "^https?://[^/]+", "")
  if ($ok) { Ok ("{0,-12} {1,-4} {2} -> {3} want {4} {5}" -f $Face, $Method, $path, $r.Code, ($Expect -join "/"), $Note) }
  else { Bad ("{0,-12} {1,-4} {2} -> {3} want {4} {5} | {6}" -f $Face, $Method, $path, $r.Code, ($Expect -join "/"), $Note, (Short $r.Body 100)) }
  $script:Rows += [pscustomobject]@{
    face = $Face; method = $Method; path = $path
    code = $r.Code; want = ($Expect -join "/"); ok = $ok; snippet = (Short $r.Body 140)
  }
  $script:Last = $r
}

function GitAt([string]$Repo, [string[]]$GitArgs) {
  $prev = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  try {
    # 2>&1 merges stderr into the pipeline; "$_" flattens each ErrorRecord to plain text,
    # otherwise the host decorates it with a "at <script>:<line> char:<n>" position suffix.
    $out = & git -C $Repo @GitArgs 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $prev
  }
  return @{ Code = $code; Out = ((@($out) | Out-String).TrimEnd()) }
}
# ------------------------------------------------------------
# 0. pick base
# ------------------------------------------------------------
Sec "0. pick base"
# Candidate order: -Base wins; otherwise the origin in the miniprogram config.ts (so a
# machine that already points at its own stack host is honoured first), then the hosts we
# have seen in the LAN rounds, then loopback. Never assume a single fixed IP.
$cfgOriginEarly = ""
$cfgEarly = Join-Path $Miniprogram "packages\miniprogram\utils\config.ts"
if (Test-Path $cfgEarly) {
  $earlyText = Get-Content -LiteralPath $cfgEarly -Raw
  if ($earlyText -match "LOCAL_GATEWAY_ORIGIN\s*=\s*['`"]([^'`"]+)['`"]") { $cfgOriginEarly = $matches[1].TrimEnd("/") }
}
if ($Base) {
  $candidates = @($Base.TrimEnd("/"))
} else {
  $candidates = @()
  if ($cfgOriginEarly) { $candidates += $cfgOriginEarly }
  $candidates += @("http://192.168.3.96:3333", "http://192.168.110.119:3333", "http://127.0.0.1:3333")
  $candidates = @($candidates | Where-Object { $_ } | Select-Object -Unique)
}
if ($cfgOriginEarly -and -not $Base) { Inf ("config.ts origin = " + $cfgOriginEarly + " (tried first)") }
$Base = ""
foreach ($c in $candidates) {
  $h = Req "GET" ($c + "/health")
  if ($h.Code -eq 200) {
    $Base = $c
    Ok ("gateway /health 200 @ " + $c + " | " + (Short $h.Body 60))
    break
  }
  Inf ("unreachable " + $c + " (code=" + $h.Code + ")")
}
if (-not $Base) {
  Bad ("no gateway answered /health on: " + ($candidates -join ", "))
  Write-Host "  A wrong base is NOT a login bug: the stack host announces its LAN IP each round" -ForegroundColor Yellow
  Write-Host "  and it changes with the subnet (192.168.110.119 -> 192.168.3.96 -> ...)." -ForegroundColor Yellow
  Write-Host "  Pass -Base http://<current-ip>:3333, or fix LOCAL_GATEWAY_ORIGIN in config.ts." -ForegroundColor Yellow
}
$LoomaBase = ($Base -replace ":3333$", ":5200")

# ------------------------------------------------------------
# 1. sync remotes (fetch only; ff-pull when behind and clean)
# ------------------------------------------------------------
Sec "1. sync remotes"
if ($SkipSync) {
  Inf "sync skipped (-SkipSync)"
} else {
  $repos = @(
    @{ Name = "planetx-miniprogram"; Path = $Miniprogram },
    @{ Name = "zervi-rust";          Path = $ZerviRust }
  )
  foreach ($repo in $repos) {
    $name = $repo.Name; $path = $repo.Path
    if (-not (Test-Path (Join-Path $path ".git"))) { Bad ("$name : not a git repo ($path) -- pass -Miniprogram <path> if it lives elsewhere"); continue }
    $f = GitAt $path @("fetch", "--all", "--prune")
    if ($f.Code -ne 0) { Bad ("$name : git fetch failed -> " + (Short $f.Out 160)); continue }
    $lr = GitAt $path @("rev-list", "--left-right", "--count", "origin/main...HEAD")
    if ($lr.Code -ne 0) { Inf ("$name : no origin/main to compare"); continue }
    $nums = @(($lr.Out -split "\s+") | Where-Object { $_ -ne "" })
    $behind = [int]$nums[0]
    $ahead = [int]$nums[1]
    Write-Host ("  " + $name + " : " + (GitAt $path @("log", "-1", "--oneline")).Out)
    if ($behind -eq 0 -and $ahead -eq 0) { Ok ("$name : in sync with origin/main") }
    else { Inf ("$name : ahead=" + $ahead + " behind=" + $behind) }
    if ($behind -gt 0) {
      # Never fast-forward over local edits: git refuses anyway, and a blocked pull inside
      # an acceptance run reads as a mysterious FAIL. Report the blocking files instead.
      $dirty = @((GitAt $path @("status", "--porcelain")).Out -split "`r?`n" | Where-Object { $_ -ne "" })
      if ($dirty.Count -gt 0) {
        Inf ("$name : behind=" + $behind + " but working tree dirty (" + $dirty.Count + " files) -- auto-pull skipped")
        foreach ($d in ($dirty | Select-Object -First 8)) { Write-Host ("         " + $d) }
        Write-Host ("         reconcile: git -C " + $path + " stash push -m acceptance; git -C " + $path + " pull --ff-only; git -C " + $path + " stash pop") -ForegroundColor Yellow
        $script:Notes += ($name + " is " + $behind + " commit(s) behind origin/main; local edits block ff-pull, reconcile by hand")
      } else {
        $p = GitAt $path @("pull", "--ff-only", "--no-rebase")
        if ($p.Code -eq 0) { Ok ("$name : fast-forwarded -> " + (GitAt $path @("log", "-1", "--oneline")).Out) }
        else { Bad ("$name : pull --ff-only failed -> " + (Short $p.Out 240)) }
      }
    }
  }
}
# ------------------------------------------------------------
# 2. miniprogram guard suites (two files only)
# ------------------------------------------------------------
Sec "2. miniprogram guard tests"
if ($SkipTests) {
  Inf "tests skipped (-SkipTests)"
} elseif (-not (Test-Path (Join-Path $Miniprogram "package.json"))) {
  Bad ("miniprogram package.json not found at " + $Miniprogram + " -- pass -Miniprogram <path>")
} else {
  $suites = @(
    "packages/miniprogram/utils/__tests__/devtools-session-guard.test.ts",
    "packages/miniprogram/utils/__tests__/dev-roster.test.ts"
  )
  Push-Location $Miniprogram
  $prevEap = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  try {
    $jestOut = & npx jest @suites --silent 2>&1 | Out-String
    $jestCode = $LASTEXITCODE
  } finally {
    Pop-Location
    $ErrorActionPreference = $prevEap
  }
  foreach ($line in ($jestOut -split "`r?`n")) {
    if ($line -match "^(Tests:|Test Suites:|PASS |FAIL )") { Write-Host ("  " + $line.TrimEnd()) }
  }
  if ($jestCode -eq 0) { Ok "guard suites green" }
  else { Bad ("guard suites red (exit " + $jestCode + ") -- full output above; run npx jest once by hand if the log is empty") }
}

# ------------------------------------------------------------
# 3. looma :5200 direct (SQLite looma.db rides along)
# ------------------------------------------------------------
Sec "3. looma :5200"
if ($SkipLooma) {
  Inf "looma skipped (-SkipLooma)"
} elseif (-not $Base) {
  Inf "looma skipped (no base)"
} else {
  $lh = Req "GET" ($LoomaBase + "/health")
  if ($lh.Code -eq 200) { Ok ("looma /health 200 @ " + $LoomaBase + " | " + (Short $lh.Body 90)) }
  else { Bad ("looma /health code=" + $lh.Code + " @ " + $LoomaBase + " | " + (Short $lh.Body 90)) }
}

# Roster pinned to scripts/local-dev-up/TEST-IDENTITY.md (same table as config.ts)
$Roster = [ordered]@{
  free      = @{ Email = "beta_free@looma.test";      Id = "00000000-0000-4000-8000-000000000001"; Tier = "free";      Phone = "13800001001"; FlexRole = "candidate"; Who = "worker" }
  supporter = @{ Email = "beta_supporter@looma.test"; Id = "00000000-0000-4000-8000-000000000002"; Tier = "supporter"; Phone = $null;         FlexRole = $null;       Who = "" }
  pro       = @{ Email = "beta_pro@looma.test";       Id = "00000000-0000-4000-8000-000000000003"; Tier = "pro";       Phone = "13800001003"; FlexRole = "recruiter"; Who = "recruiter" }
  admin     = @{ Email = "beta_admin@looma.test";     Id = "00000000-0000-4000-8000-000000000004"; Tier = "pro";       Phone = $null;         FlexRole = $null;       Who = "" }
}
$Tokens = @{}
$FlexTokens = @{}
# ------------------------------------------------------------
# 4. roster login x4 (POST /v1/auth/login) -> sub / user.id / tier / iss
# ------------------------------------------------------------
Sec "4. looma roster login x4"
if (-not $Base) {
  Inf "skipped (no base)"
} else {
  foreach ($k in $Roster.Keys) {
    $r = $Roster[$k]
    $short = "..." + $r.Id.Substring($r.Id.Length - 4)
    $res = Req "POST" ($Base + "/v1/auth/login") "" @{ email = $r.Email; password = $Password }
    $j = $null
    try { $j = $res.Body | ConvertFrom-Json } catch { }
    $token = ""
    if ($j) {
      if ($j.access_token) { $token = [string]$j.access_token }
      elseif ($j.token) { $token = [string]$j.token }
    }
    if ($res.Code -ne 200 -or -not $token) {
      Bad ("$k login code=" + $res.Code + " | " + (Short $res.Body 100))
      $script:Rows += [pscustomobject]@{ face = "looma-login"; method = "POST"; path = "/v1/auth/login"; code = $res.Code; want = "200"; ok = $false; snippet = (Short $res.Body 140) }
      continue
    }
    $Tokens[$k] = $token
    $pl = JwtPayload $token
    $sub = ""; if ($pl -and $pl.sub) { $sub = [string]$pl.sub }
    $iss = ""; if ($pl -and $pl.iss) { $iss = [string]$pl.iss }
    $uid = ""; if ($j.user -and $j.user.id) { $uid = [string]$j.user.id }
    $tier = ""; if ($j.user -and $j.user.tier) { $tier = [string]$j.user.tier }
    if ($sub -eq $r.Id -or $uid -eq $r.Id) { Ok ("$k sub/user.id = $short") }
    else { Bad ("$k identity want $($r.Id) got sub=$sub user.id=$uid") }
    if ($iss -eq "looma") { Ok ("$k token iss looma") } else { Bad ("$k token iss want looma got $iss") }
    if ($tier -eq $r.Tier) { Ok ("$k tier $tier") } else { Bad ("$k tier want $($r.Tier) got $tier") }
    Check "looma" "GET" ($Base + "/v1/auth/profile") @(200) $token "$k profile"
    if ($script:Last.Code -eq 200) {
      $pj = $null; try { $pj = $script:Last.Body | ConvertFrom-Json } catch { }
      if ($pj -and $pj.id -eq $r.Id) { Ok ("$k profile id = $short") }
      else { Bad ("$k profile id want $($r.Id) got $(if ($pj) { $pj.id } else { '(none)' })") }
    }
  }
}

# ------------------------------------------------------------
# 5. flexjob phone login (worker / recruiter) + flexjob faces
# ------------------------------------------------------------
Sec "5. flexjob phone login"
if (-not $Base) {
  Inf "skipped (no base)"
} else {
  foreach ($k in $Roster.Keys) {
    $r = $Roster[$k]
    if (-not $r.Phone) { continue }
    $short = "..." + $r.Id.Substring($r.Id.Length - 4)
    $res = Req "POST" ($Base + "/api/v1/auth/login/password") "" @{ account = $r.Phone; password = $Password }
    $j = $null
    try { $j = $res.Body | ConvertFrom-Json } catch { }
    if ($res.Code -ne 200 -or -not $j -or -not $j.success) {
      Bad ("$($r.Who) $($r.Phone) login code=" + $res.Code + " | " + (Short $res.Body 110))
      $script:Rows += [pscustomobject]@{ face = "flex-auth"; method = "POST"; path = "/api/v1/auth/login/password"; code = $res.Code; want = "200"; ok = $false; snippet = (Short $res.Body 140) }
      continue
    }
    $ftoken = [string]$j.data.token
    $FlexTokens[$k] = $ftoken
    $fp = JwtPayload $ftoken
    $fsub = ""; if ($fp -and $fp.sub) { $fsub = [string]$fp.sub }
    $frole = ""; if ($fp -and $fp.role) { $frole = [string]$fp.role }
    $fuid = ""; if ($j.data.user_info -and $j.data.user_info.id) { $fuid = [string]$j.data.user_info.id }
    if ($fsub -eq $r.Id -or $fuid -eq $r.Id) { Ok ("$($r.Who) $($r.Phone) -> $short") }
    else { Bad ("$($r.Who) $($r.Phone) identity want $($r.Id) got sub=$fsub user_info.id=$fuid") }
    if ($frole -eq $r.FlexRole) { Ok ("$($r.Who) role $frole") }
    else { Bad ("$($r.Who) role want $($r.FlexRole) got $frole") }
  }
  $ft = $FlexTokens["free"]
  if (-not $ft) { $ft = $FlexTokens["pro"] }
  if (-not $ft) {
    # No flex token means the phone login above already went red; probing with an empty
    # Authorization header would only produce a second, misleading 401.
    Inf "no flex token (worker/recruiter login failed) -- flexjob faces skipped"
  } else {
    Check "flex-job:3008"  "GET" ($Base + "/api/v1/flexjob/tasks")      @(200) $ft "worker token reads task list"
    Check "flex-user:3002" "GET" ($Base + "/api/v1/flexjob/workers/me") @(200, 404) $ft "profile row (404 = not registered yet)"
    Check "flex-user:3002" "GET" ($Base + "/api/v1/flexjob/workers")    @(405) $ft "POST-only create entry (405 needs a valid token)"
  }
  Check "flex-co:3006"   "GET" ($Base + "/api/v1/company/companies")  @(200) $FlexTokens["pro"] "FlexJob ledger, recruiter token"
}
# ------------------------------------------------------------
# 6. business faces, per role token
# ------------------------------------------------------------
Sec "6. business faces"
if (-not $Base) {
  Inf "skipped (no base)"
} else {
  $tk = { param($k) if ($Tokens.ContainsKey($k)) { $Tokens[$k] } else { "" } }
  Check "resume:3003"      "GET" ($Base + "/v1/resume/list")            @(200) (& $tk "free")      "free can list resumes"
  Check "job:3004"         "GET" ($Base + "/v1/jobs/list")              @(200) (& $tk "free")      "free job feed"
  Check "job:3004"         "GET" ($Base + "/v1/jobs/recommend")         @(200) (& $tk "free")      "free recommended"
  Check "application:3005" "GET" ($Base + "/v1/application")            @(200) (& $tk "free")      "free applications"
  Check "looma:quota"      "GET" ($Base + "/v1/quota")                  @(200) (& $tk "free")      "free quota"
  Check "looma:referral"   "GET" ($Base + "/v1/referral/my-codes")      @(200) (& $tk "free")      "free referral codes"
  Check "looma:quota"      "GET" ($Base + "/v1/quota")                  @(200) (& $tk "supporter") "supporter quota"
  Check "resume:3003"      "GET" ($Base + "/v1/resume/list")            @(200) (& $tk "supporter") "supporter resumes"
  Check "company:3010"     "GET" ($Base + "/v1/enterprise/profile")     @(200, 404) (& $tk "pro")  "200 bound / 404 not bound"
  Check "company:3010"     "GET" ($Base + "/v1/enterprise/candidates")  @(200, 404) (& $tk "pro")  "200 bound / 404 not bound"
  Check "job:3004"         "GET" ($Base + "/v1/job-posts")              @(200) (& $tk "pro")       "pro job posts"
  Check "looma:quota"      "GET" ($Base + "/v1/quota")                  @(200) (& $tk "pro")       "pro quota"
  Check "resume:3003"      "GET" ($Base + "/v1/resume/list")            @(200) (& $tk "admin")     "admin reads resumes"
  Check "job:3004"         "GET" ($Base + "/v1/jobs/list")              @(200) (& $tk "admin")     "admin job feed"
}

# ------------------------------------------------------------
# 7. authz negatives (tier isolation must actually bite)
# ------------------------------------------------------------
Sec "7. authz negatives"
if (-not $Base) {
  Inf "skipped (no base)"
} else {
  $tk = { param($k) if ($Tokens.ContainsKey($k)) { $Tokens[$k] } else { "" } }
  Check "admin"  "GET" ($Base + "/v1/admin/stats")   @(403, 401) (& $tk "free")      "free must not reach admin"
  Check "admin"  "GET" ($Base + "/v1/admin/stats")   @(403, 401) (& $tk "pro")       "pro must not reach admin"
  Check "admin"  "GET" ($Base + "/v1/admin/stats")   @(200)      (& $tk "admin")     "admin allowed"
  Check "admin"  "GET" ($Base + "/v1/admin/funnel")  @(200)      (& $tk "admin")     "admin funnel"
  Check "admin"  "GET" ($Base + "/v1/admin/health")  @(200)      (& $tk "admin")     "admin health"
  Check "admin"  "GET" ($Base + "/v1/admin/llm-ops") @(200, 403) (& $tk "admin")     "llm ops"
  Check "looma"  "GET" ($Base + "/v1/auth/profile")  @(401, 403) ""                  "no token must be rejected"
  Check "flex"   "GET" ($Base + "/api/v1/flexjob/workers/me") @(401, 403) ""         "no token must be rejected"
  if ($Tokens.ContainsKey("supporter") -and $Tokens["supporter"]) {
    Check "flex" "GET" ($Base + "/api/v1/flexjob/workers/me") @(401, 403) $Tokens["supporter"] "looma token must not pass flex-auth"
  }
}
# ------------------------------------------------------------
# 8. known gaps (documented, expected to stay red until fixed)
# ------------------------------------------------------------
Sec "8. known gaps"
if (-not $Base) {
  Inf "skipped (no base)"
} else {
  # :3007 upload is NOT listening in the local stack. Evidence 2026-11-12: /api/v1/upload/*
  # answers 502 (gateway has the route, no upstream). A real upload is a write op and is
  # deliberately NOT probed here. 404 is accepted too: it only means the gateway has no
  # /api/v1/upload/resume fallback for this sub path -- still "upload not available".
  Check "upload:3007" "GET" ($Base + "/api/v1/upload/resume") @(502, 503, 404) "" "3007 upload not running = known gap (documented, not a regression)"
}
# ------------------------------------------------------------
# 9. miniprogram config vs the base that actually answered
# ------------------------------------------------------------
Sec "9. miniprogram config"
$cfgPath = Join-Path $Miniprogram "packages\miniprogram\utils\config.ts"
$origin = ""
if (Test-Path $cfgPath) {
  $cfg = Get-Content -LiteralPath $cfgPath -Raw
  $useLocal = $false
  if ($cfg -match "USE_LOCAL_GATEWAY\s*=\s*(\w+)") { $useLocal = ($matches[1] -eq "true") }
  if ($cfg -match "LOCAL_GATEWAY_ORIGIN\s*=\s*['`"]([^'`"]+)['`"]") { $origin = $matches[1] }
  if ($useLocal) { Ok "USE_LOCAL_GATEWAY = true (local integration state)" }
  else { Inf "USE_LOCAL_GATEWAY = false (release state -- devtools will hit production)" }
  if (-not $origin) { Bad "LOCAL_GATEWAY_ORIGIN not found in config.ts" }
  elseif (-not $Base) { Inf ("LOCAL_GATEWAY_ORIGIN = " + $origin + " (no base to compare)") }
  elseif ($origin.TrimEnd("/") -eq $Base) { Ok ("config origin == reachable base (" + $origin + ")") }
  else {
    Bad ("config origin " + $origin + " != reachable base " + $Base + " -> devtools login would hit a dead port")
    $script:Notes += ("config.ts LOCAL_GATEWAY_ORIGIN is " + $origin + " but the stack answered on " + $Base)
  }
} else {
  Bad ("config.ts not found: " + $cfgPath)
}

# ------------------------------------------------------------
# 10. report
# ------------------------------------------------------------
Sec "10. report"
$stamp = Get-Date -Format "yyyyMMdd-HHmm"
$reportPath = Join-Path $ReportDir ("stack-" + $stamp + ".md")
$lines = @()
$lines += "# full-stack acceptance -- " + (Get-Date -Format "yyyy-MM-dd HH:mm")
$lines += ""
$lines += "- base: " + $Base
$lines += "- looma: " + $LoomaBase
$lines += "- PASS=" + $script:Pass + " FAIL=" + $script:Fail + " INFO=" + $script:Info
$lines += "- script: scripts/local-dev-up/verify-stack.ps1 (read-only probes; no claim/create/join/upload)"
$lines += "- host: " + $env:COMPUTERNAME + " @ " + $PSVersionTable.PSVersion.ToString()
$lines += ""
$lines += "| face | method | path | got | want | ok |"
$lines += "|---|---|---|---|---|---|"
foreach ($row in $script:Rows) {
  $mark = "no"; if ($row.ok) { $mark = "yes" }
  $lines += "| " + $row.face + " | " + $row.method + " | " + $row.path + " | " + $row.code + " | " + $row.want + " | " + $mark + " |"
}
if ($script:Notes.Count -gt 0) {
  $lines += ""
  $lines += "## notes"
  foreach ($n in $script:Notes) { $lines += "- " + $n }
}
$lines += ""
$lines += "## reading the numbers"
$lines += ""
$lines += "- FAIL on every row with code 0 = wrong base, not a login bug. Re-run with -Base <ip>:3333."
$lines += "- upload:3007 staying 502/404 is the documented gap (service not started)."
$lines += "- admin 403 for free/pro and 200 for admin is the tier isolation contract."
$lines += "- section 2 runs two guard suites only: config.ts is in local-test state, so the"
$lines += "  full suite fails on config.test.ts by design. Use -SkipTests for HTTP-only runs."
$lines += "- roster identity is pinned to scripts/local-dev-up/TEST-IDENTITY.md; a wrong id or"
$lines += "  tier means the stack was seeded from a different table, not a code regression."
$lines += ""
Set-Content -LiteralPath $reportPath -Value $lines -Encoding UTF8
Write-Host ""
Write-Host ("PASS=" + $script:Pass + " FAIL=" + $script:Fail + " INFO=" + $script:Info)
Write-Host ("report -> " + $reportPath)
if ($script:Fail -eq 0) {
  Write-Host ""
  Write-Host "ALL GREEN: full stack acceptance surface passed." -ForegroundColor Green
  exit 0
}
Write-Host ""
Write-Host "RED: inspect the FAIL rows above before touching code." -ForegroundColor Yellow
exit 1






