-- 招聘会现场签到。幂等：已有表不会重建。
CREATE TABLE IF NOT EXISTS jobfair_checkins (
    id            text PRIMARY KEY,
    user_id       text NOT NULL REFERENCES users (id),
    event_id      text,
    intent        text DEFAULT '',
    checked_in_at timestamptz DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_jobfair_checkins_user
    ON jobfair_checkins (user_id, checked_in_at DESC);
