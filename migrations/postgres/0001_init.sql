-- Portable schema rules (ADR 0007): i64 ids, unix-ms timestamps, TEXT enums with CHECK, TEXT json.

CREATE TABLE settings (
    key        TEXT   PRIMARY KEY NOT NULL,
    value_json TEXT   NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE jobs (
    id           BIGINT  GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind         TEXT    NOT NULL,
    payload_json TEXT    NOT NULL DEFAULT '{}',
    status       TEXT    NOT NULL DEFAULT 'pending'
                 CHECK (status IN ('pending', 'running', 'paused', 'completed', 'failed', 'interrupted')),
    attempts     INTEGER NOT NULL DEFAULT 0,
    run_at       BIGINT  NOT NULL,
    locked_until BIGINT,
    last_error   TEXT,
    created_at   BIGINT  NOT NULL,
    updated_at   BIGINT  NOT NULL
);

CREATE INDEX jobs_status_run_at ON jobs (status, run_at);
