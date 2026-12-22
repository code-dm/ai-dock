-- 目前只允许一个管理员，由 create-admin 命令保证
CREATE TABLE admins (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username      text NOT NULL UNIQUE,
    password_hash text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now()
);

-- 只保存令牌的哈希：数据库泄露后也无法冒用会话
CREATE TABLE sessions (
    token_hash bytea PRIMARY KEY,
    admin_id   bigint NOT NULL REFERENCES admins (id) ON DELETE CASCADE,
    csrf_token text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);

-- 按提交的用户名计数，用户名不存在时也一样，避免被用来试探用户名
CREATE TABLE login_failures (
    username   text PRIMARY KEY,
    failures   integer NOT NULL,
    updated_at timestamptz NOT NULL
);

CREATE TABLE audit_log (
    id     bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at     timestamptz NOT NULL DEFAULT now(),
    actor  text NOT NULL,
    action text NOT NULL,
    detail jsonb NOT NULL DEFAULT '{}'
);

-- 二维码图片。id 是"内容的 SHA-256.扩展名"，内容不会变，可以长期缓存。
-- 存在数据库里，备份时只需要备份数据库
CREATE TABLE images (
    id         text PRIMARY KEY,
    bytes      bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- 只有一行
CREATE TABLE support (
    id        boolean PRIMARY KEY DEFAULT true CHECK (id),
    wechat    text,
    wechat_qr text REFERENCES images (id),
    phone     text,
    hours     text,
    wecom_url text
);
INSERT INTO support DEFAULT VALUES;

CREATE TABLE community_groups (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name          text NOT NULL,
    number        text,
    platforms     text[] NOT NULL,
    sort          integer NOT NULL DEFAULT 0,
    qr_kind       text,
    qr_image      text REFERENCES images (id),
    qr_expires_at timestamptz,
    CHECK ((qr_kind IS NULL) = (qr_image IS NULL)),
    CHECK (qr_kind IS DISTINCT FROM 'group' OR qr_expires_at IS NOT NULL)
);

CREATE TABLE tool_display (
    tool_id  text PRIMARY KEY,
    enabled  boolean NOT NULL,
    sort     integer NOT NULL,
    featured boolean NOT NULL,
    category text
);

CREATE TABLE releases (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    version         text NOT NULL UNIQUE,
    notes           text NOT NULL,
    -- {"darwin-aarch64": {"url": "...", "signature": "..."}, ...}
    platforms       jsonb NOT NULL,
    published       boolean NOT NULL DEFAULT false,
    rollout_percent integer NOT NULL DEFAULT 100 CHECK (rollout_percent BETWEEN 0 AND 100),
    mandatory       boolean NOT NULL DEFAULT false,
    created_at      timestamptz NOT NULL DEFAULT now(),
    -- 第一次发布的时间
    published_at    timestamptz
);

-- 每天每种组合只记一个次数，不保存单条记录，也就没有可以关联到个人的信息
CREATE TABLE install_stats (
    day         date NOT NULL,
    tool_id     text NOT NULL,
    action      text NOT NULL,
    result      text NOT NULL,
    -- 没有失败时为空字符串（主键不能含 NULL）
    error_kind  text NOT NULL,
    platform    text NOT NULL,
    app_version text NOT NULL,
    count       bigint NOT NULL,
    PRIMARY KEY (day, tool_id, action, result, error_kind, platform, app_version)
);
