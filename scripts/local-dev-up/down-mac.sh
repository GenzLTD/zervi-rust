#!/usr/bin/env bash
# 停 Mac 联调栈里的 resume / job / gateway。只有本脚本拉起的 stub 才停 :5200。
# 不停止 ServBay PostgreSQL，也不停止真 looma。
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "down-mac.sh 只用于 macOS。Windows 请用 scripts/local-dev-up/down.ps1。" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PID_FILE="$ROOT/.tmp-pg/pids.txt"

kill_pid() {
  local pid="$1"
  [[ -z "$pid" ]] && return 0
  kill "$pid" 2>/dev/null || true
}

echo "== local-dev-down (mac) =="

if [[ -f "$PID_FILE" ]]; then
  while IFS='=' read -r k v; do
    [[ -z "${v:-}" ]] && continue
    echo "kill $k pid=$v"
    kill_pid "$v"
  done < "$PID_FILE"
fi

stub_pid=""
if [[ -f "$PID_FILE" ]]; then
  stub_pid="$(awk -F= '$1=="stub"{print $2}' "$PID_FILE")"
fi
if [[ -n "$stub_pid" ]]; then
  pids="$(lsof -nP -tiTCP:5200 -sTCP:LISTEN 2>/dev/null || true)"
  if [[ " $pids " == *" $stub_pid "* ]]; then
    echo "[port] stop stub :5200 ($stub_pid)"
    kill "$stub_pid" 2>/dev/null || true
  fi
fi

for port in 3004 3003 3333; do
  pids="$(lsof -nP -tiTCP:"$port" -sTCP:LISTEN 2>/dev/null || true)"
  if [[ -n "$pids" ]]; then
    echo "[port] stop :$port ($pids)"
    # shellcheck disable=SC2086
    kill $pids 2>/dev/null || true
  fi
done

echo "done. Postgres 保持运行。日志仍在 $ROOT/.tmp-pg （gitignore）。"
