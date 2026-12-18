-- 招聘会求职者面（企业 / 收藏 / 在线简历 / 场次预约 / 服务记录 / 反馈）。
-- 形状对齐 looma product_schema 的 jobfair 段，类型改为 Postgres。
-- 会务主办、短信供应商、企查查不在这张表里。
-- 幂等：已有表不会重建。

CREATE TABLE IF NOT EXISTS companies (
    id          text PRIMARY KEY,
    name        text NOT NULL,
    booth_no    text DEFAULT '',
    industry    text DEFAULT '',
    city        text DEFAULT '',
    attendance  text DEFAULT 'online_offline',
    job_count   integer DEFAULT 0,
    created_at  timestamptz DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_companies_booth ON companies (booth_no);
CREATE INDEX IF NOT EXISTS idx_companies_attendance ON companies (attendance);

CREATE TABLE IF NOT EXISTS favorites (
    id          text PRIMARY KEY,
    user_id     text NOT NULL REFERENCES users (id),
    fav_type    text NOT NULL,
    target_id   text NOT NULL,
    created_at  timestamptz DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_favorites_unique
    ON favorites (user_id, fav_type, target_id);

CREATE TABLE IF NOT EXISTS online_resumes (
    id            text PRIMARY KEY,
    user_id       text NOT NULL REFERENCES users (id),
    doc           text NOT NULL DEFAULT '{}',
    last_saved_at timestamptz DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_online_resumes_user ON online_resumes (user_id);

CREATE TABLE IF NOT EXISTS appointment_sessions (
    id           text PRIMARY KEY,
    venue        text NOT NULL,
    date         text NOT NULL,
    time_slot    text NOT NULL,
    capacity     integer NOT NULL DEFAULT 0,
    booked_count integer NOT NULL DEFAULT 0,
    deadline     text,
    status       text DEFAULT 'open',
    event_id     text,
    created_at   timestamptz DEFAULT now()
);

CREATE TABLE IF NOT EXISTS appointment_records (
    id           text PRIMARY KEY,
    user_id      text NOT NULL REFERENCES users (id),
    role         text NOT NULL,
    phone        text DEFAULT '',
    name         text DEFAULT '',
    id_type      text DEFAULT '',
    id_number    text DEFAULT '',              -- 预约不写入证件号；列留空，重复预约按 user_id + session_id 判断
    city         text DEFAULT '',
    university   text DEFAULT '',
    education    text DEFAULT '',
    major        text DEFAULT '',
    session_id   text REFERENCES appointment_sessions (id),
    submitted_at timestamptz DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_appointment_records_unique
    ON appointment_records (user_id, session_id);

CREATE TABLE IF NOT EXISTS service_records (
    id          text PRIMARY KEY,
    user_id     text NOT NULL REFERENCES users (id),
    record_type text NOT NULL,
    summary     text DEFAULT '',
    ref_id      text DEFAULT '',
    created_at  timestamptz DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_service_records_user
    ON service_records (user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS feedback (
    id         text PRIMARY KEY,
    user_id    text REFERENCES users (id),
    content    text NOT NULL,
    created_at timestamptz DEFAULT now()
);

-- 求职会话：打开匹配才 active，离开后 ended。静默期即使同意还在也不读简历。
-- last_seen 用于空闲 TTL（24h 无访问视为自动结束），见 job-service jobfair.rs。
CREATE TABLE IF NOT EXISTS seeking_sessions (
    user_id    text PRIMARY KEY REFERENCES users (id),
    status     text NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    ended_at   timestamptz,
    last_seen  timestamptz NOT NULL DEFAULT now()
);
-- 已建过表的本地库补列（幂等）。
ALTER TABLE seeking_sessions ADD COLUMN IF NOT EXISTS last_seen timestamptz NOT NULL DEFAULT now();
