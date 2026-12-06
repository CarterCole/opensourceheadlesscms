-- Webhooks managed from the admin API/UI. Hooks in cms.toml ([[webhooks]]) are not stored here.
CREATE TABLE IF NOT EXISTS _cms_webhooks (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL,
    url               TEXT NOT NULL,
    events            TEXT NOT NULL DEFAULT '[]',
    content_types     TEXT NOT NULL DEFAULT '[]',
    secret            TEXT NOT NULL,
    active            BOOLEAN NOT NULL DEFAULT TRUE,
    created_by        TEXT NOT NULL,
    created_at        TEXT NOT NULL,
    last_status       INTEGER,
    last_error        TEXT,
    last_delivered_at TEXT
);
