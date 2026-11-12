#!/usr/bin/env bash
# 只读对账：Looma SQLite 四个 beta 邮箱、FlexJob 两个手机号、
# genzltd 四条无口令影子行是否仍是名册 id。
# 不 seed、不 UPDATE、不连 :3306、不连云上四台。
# genzltd 在本机 :5432，密码可用 GENZLTD_PASSWORD 覆盖（默认 postgres）。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WWW="$(cd "$SCRIPT_DIR/../../.." && pwd)"
LOOMA_DB="${LOOMA_DB:-$WWW/looma-zervi/backend/data/looma.db}"
FLEXJOB_MYSQL_CONTAINER="${FLEXJOB_MYSQL_CONTAINER:-flexjob-mysql}"

fail=0
ok() { printf 'ok   %s\n' "$1"; }
bad() { printf 'FAIL %s\n' "$1" >&2; fail=1; }

expect_looma() {
  local email="$1" id="$2"
  local got
  got="$(sqlite3 "$LOOMA_DB" "SELECT id || '|' || COALESCE(principal_sub,'') FROM users WHERE email = '$email';")"
  if [[ "$got" == "$id|$id" ]]; then
    ok "looma $email $id"
  else
    bad "looma $email want $id|$id got ${got:-<missing>}"
  fi
}

expect_flexjob() {
  local phone="$1" id="$2" role="$3"
  local got
  got="$(docker exec "$FLEXJOB_MYSQL_CONTAINER" mysql -uroot -pflexjob_root -N -e \
    "SELECT CONCAT(id,'|',role) FROM adirp_auth.users WHERE phone = '$phone';" 2>/dev/null | tr -d '\r')"
  if [[ "$got" == "$id|$role" ]]; then
    ok "flexjob $phone $id $role"
  else
    bad "flexjob $phone want $id|$role got ${got:-<missing>}"
  fi
}

if [[ ! -f "$LOOMA_DB" ]]; then
  bad "looma db missing: $LOOMA_DB"
  exit 1
fi

expect_looma beta_free@looma.test      00000000-0000-4000-8000-000000000001
expect_looma beta_supporter@looma.test 00000000-0000-4000-8000-000000000002
expect_looma beta_pro@looma.test       00000000-0000-4000-8000-000000000003
expect_looma beta_admin@looma.test     00000000-0000-4000-8000-000000000004

extra="$(sqlite3 "$LOOMA_DB" "SELECT email FROM users WHERE email LIKE 'beta_%@looma.test' AND email NOT IN ('beta_free@looma.test','beta_supporter@looma.test','beta_pro@looma.test','beta_admin@looma.test');")"
if [[ -n "$extra" ]]; then
  bad "extra beta emails: $extra"
else
  ok "looma beta emails = 4"
fi

expect_flexjob 13800001001 00000000-0000-4000-8000-000000000001 candidate
expect_flexjob 13800001003 00000000-0000-4000-8000-000000000003 recruiter

flex_n="$(docker exec "$FLEXJOB_MYSQL_CONTAINER" mysql -uroot -pflexjob_root -N -e \
  "SELECT COUNT(*) FROM adirp_auth.users;" 2>/dev/null | tr -d '\r')"
if [[ "$flex_n" == "2" ]]; then
  ok "flexjob users = 2"
else
  bad "flexjob users want 2 got ${flex_n:-<missing>}"
fi

expect_genzltd() {
  local email="$1" id="$2" role="$3" tier="$4"
  local got
  got="$(PGPASSWORD="${GENZLTD_PASSWORD:-postgres}" psql -h 127.0.0.1 -U postgres -d genzltd -At -c \
    "SELECT id || '|' || role || '|' || tier || '|' || CASE WHEN password_hash IS NULL OR password_hash = '' THEN 'empty' ELSE 'set' END FROM users WHERE email = '$email';" 2>/dev/null | tr -d '\r')"
  if [[ "$got" == "$id|$role|$tier|empty" ]]; then
    ok "genzltd $email $id"
  else
    bad "genzltd $email want $id|$role|$tier|empty got ${got:-<missing>}"
  fi
}

expect_genzltd beta_free@looma.test      00000000-0000-4000-8000-000000000001 user  free
expect_genzltd beta_supporter@looma.test 00000000-0000-4000-8000-000000000002 user  supporter
expect_genzltd beta_pro@looma.test       00000000-0000-4000-8000-000000000003 user  pro
expect_genzltd beta_admin@looma.test     00000000-0000-4000-8000-000000000004 admin pro

if [[ "$fail" -ne 0 ]]; then
  exit 1
fi
printf 'identity ledger matches roster\n'
