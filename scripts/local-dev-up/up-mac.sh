#!/usr/bin/env bash
# Mac 本机联调：沿用已经在跑的 ServBay PostgreSQL，不另起 :55433 临时库。
# Windows 仍用 up.ps1 / up.sh。
#
#   bash scripts/local-dev-up/up-mac.sh
#   SKIP_BUILD=1 bash scripts/local-dev-up/up-mac.sh
#
# 数据库连接取仓根 .env 的 DATABASE_URL（这台机器是 127.0.0.1:5432/genzltd）。
# .tmp-pg/ 只放日志、PID 和 consent 落盘，已 gitignore。
set -euo pipefail
export NO_PROXY="${NO_PROXY:-127.0.0.1,localhost,::1}"
export no_proxy="$NO_PROXY"
unset HTTP_PROXY HTTPS_PROXY http_proxy https_proxy || true

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
TMP="$ROOT/.tmp-pg"
LOG="$TMP"
PID_FILE="$TMP/pids.txt"
STORE="$TMP/consent_store.json"
ENV_FILE="$ROOT/.env"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "up-mac.sh 只用于 macOS。Windows 请用 scripts/local-dev-up/up.ps1。" >&2
  exit 1
fi
if [[ ! -f "$ENV_FILE" ]]; then
  echo "缺少 $ENV_FILE。按 docs/local-full-test.md 写一份，DATABASE_URL 指向本机 ServBay。" >&2
  exit 1
fi

mkdir -p "$TMP"

# 只解析连接信息，不打印口令。
eval "$(python3 - "$ENV_FILE" <<'PY'
import shlex, sys
vals = {}
for line in open(sys.argv[1], encoding="utf-8"):
    line = line.strip()
    if not line or line.startswith("#") or "=" not in line:
        continue
    k, v = line.split("=", 1)
    vals[k.strip()] = v.strip().strip('"').strip("'")
url = vals.get("DATABASE_URL", "")
if not url.startswith("postgres"):
    sys.exit("DATABASE_URL 不是 postgres 连接串")
print("DATABASE_URL=" + shlex.quote(url))
print("JWT_SECRET=" + shlex.quote(vals.get("JWT_SECRET", "")))
PY
)"

if [[ -z "${JWT_SECRET:-}" ]]; then
  echo ".env 里没有 JWT_SECRET。" >&2
  exit 1
fi

PSQL="${PSQL:-psql}"
if ! command -v "$PSQL" >/dev/null 2>&1; then
  echo "找不到 psql。本机 ServBay 的客户端在 /Applications/ServBay/bin。" >&2
  exit 1
fi

echo "== local-dev-up (mac, existing postgres) =="
echo "[pg] ping $DATABASE_URL" | sed -E 's#(postgres(ql)?://[^:]+:)[^@]+@#\1***@#'
"$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -c "SELECT 1" >/dev/null

db_exists() {
  "$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -tAc \
    "SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='$1'" \
    | grep -q 1
}

if ! db_exists documents; then
  echo "[pg] apply genzltd_schema_v0.3.sql"
  "$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -f "$ROOT/shared/genzltd_schema_v0.3.sql"
fi
if ! db_exists resume_blacklist; then
  echo "[pg] apply resume_blacklist_v0.1.sql"
  "$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -f "$ROOT/shared/resume_blacklist_v0.1.sql"
fi
if ! db_exists companies; then
  echo "[pg] apply jobfair_v1.sql"
  "$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -f "$ROOT/shared/jobfair_v1.sql"
fi

kill_port() {
  local port="$1"
  local pids
  pids="$(lsof -nP -tiTCP:"$port" -sTCP:LISTEN 2>/dev/null || true)"
  if [[ -n "$pids" ]]; then
    echo "[port] stop :$port ($pids)"
    # shellcheck disable=SC2086
    kill $pids 2>/dev/null || true
    sleep 0.3
  fi
}

need_build() {
  [[ "${SKIP_BUILD:-0}" == "1" ]] && return 1
  local rs="$ROOT/target/debug/resume-service"
  [[ ! -x "$rs" || ! -x "$ROOT/target/debug/job-service" || ! -x "$ROOT/target/debug/api-gateway" ]] && return 0
  find "$ROOT/resume-service/src" "$ROOT/job-service/src" "$ROOT/api-gateway/src" "$ROOT/shared/common/src" \
    -type f -name '*.rs' -newer "$rs" 2>/dev/null | grep -q . && return 0
  return 1
}

if need_build; then
  echo "[build] cargo build -p resume-service -p job-service -p api-gateway"
  (cd "$ROOT" && cargo build -p resume-service -p job-service -p api-gateway)
else
  echo "[build] skip"
fi

# :5200 留给真 looma，与 106 同一套实现。已在听则复用，不杀进程。
# 只有 USE_LEGACY_STUB=1 且 :5200 空闲时，才拉起 legacy stub。
STUB_PID=""
if curl -sS -m 1 -o /dev/null --noproxy '*' "http://127.0.0.1:5200/health" 2>/dev/null; then
  echo "[looma] reuse :5200"
elif [[ "${USE_LEGACY_STUB:-0}" == "1" ]]; then
  echo "[stub] legacy_stub_v2.py :5200"
  JWT_SECRET="$JWT_SECRET" python3 "$SCRIPT_DIR/legacy_stub_v2.py" --port 5200 --store "$STORE" \
    >"$LOG/stub.log" 2>&1 &
  STUB_PID=$!
else
  echo "请先启动本机 looma :5200。终端机联调若要用 stub，再设 USE_LEGACY_STUB=1。" >&2
  exit 1
fi

kill_port 3003
kill_port 3004
kill_port 3333

echo "[resume] :3003"
(
  cd "$ROOT"
  exec ./target/debug/resume-service
) >"$LOG/resume-service.log" 2>&1 &
RESUME_PID=$!

echo "[job] :3004"
(
  cd "$ROOT"
  exec ./target/debug/job-service
) >"$LOG/job-service.log" 2>&1 &
JOB_PID=$!

echo "[gateway] :3333"
(
  cd "$ROOT"
  export ZERVI_DEV_AUTH="${ZERVI_DEV_AUTH:-1}"
  exec ./target/debug/api-gateway
) >"$LOG/api-gateway.log" 2>&1 &
GW_PID=$!

cat > "$PID_FILE" <<EOF
stub=$STUB_PID
resume=$RESUME_PID
job=$JOB_PID
gateway=$GW_PID
EOF

ready=0
for _ in $(seq 1 40); do
  if curl -sS -m 1 -o /dev/null --noproxy '*' "http://127.0.0.1:3333/health" 2>/dev/null \
     && curl -sS -m 1 -o /dev/null --noproxy '*' "http://127.0.0.1:5200/health" 2>/dev/null \
     && curl -sS -m 1 -o /dev/null --noproxy '*' "http://127.0.0.1:3004/v1/jobs/list" 2>/dev/null; then
    ready=1
    break
  fi
  sleep 0.5
done

if [[ "$ready" != "1" ]]; then
  echo "栈没有在 20 秒内听端口。进程可能还在编译后的启动窗口里，或已经退出。" >&2
  echo "日志：$LOG/api-gateway.log  $LOG/resume-service.log  $LOG/job-service.log  $LOG/stub.log" >&2
  exit 1
fi

echo ""
echo "栈已起（未启动、未停止本机 Postgres）："
echo "  database      来自 .env 的 DATABASE_URL"
echo "  resume-service:3003  pid=$RESUME_PID"
echo "  job-service   :3004  pid=$JOB_PID"
echo "  api-gateway   :3333  pid=$GW_PID"
if [[ -n "$STUB_PID" ]]; then
  echo "  legacy stub v2:5200  pid=$STUB_PID"
else
  echo "  looma          :5200  reused"
fi
echo "Ollama 与 Tatha 不在本脚本里，见 docs/local-full-test.md。"
echo "日志：$TMP （gitignore）"
echo "抽检：bash scripts/local-dev-up/smoke_check.sh"
echo "收尾：bash scripts/local-dev-up/down-mac.sh"
