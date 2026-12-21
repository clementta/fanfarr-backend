-- Postgres twin of migrations/sqlite/0002_library.sql (all integers BIGINT).
-- MusicBrainz entities, requests, acquisition, library files, auth (ADR 0003-0007, 0011).

CREATE TABLE mb_cache (
    key        TEXT    PRIMARY KEY NOT NULL,
    payload    TEXT    NOT NULL,
    fetched_at BIGINT NOT NULL
);

CREATE TABLE artists (
    id             BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    mbid           TEXT    NOT NULL UNIQUE,
    name           TEXT    NOT NULL,
    sort_name      TEXT    NOT NULL,
    disambiguation TEXT,
    updated_at     BIGINT NOT NULL
);

CREATE TABLE releases (
    id                 BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    mbid               TEXT    NOT NULL UNIQUE,
    release_group_mbid TEXT    NOT NULL,
    title              TEXT    NOT NULL,
    artist_credit      TEXT    NOT NULL,
    album_artist_mbid  TEXT,
    status             TEXT,
    country            TEXT,
    date               TEXT,
    formats            TEXT    NOT NULL,
    track_count        BIGINT NOT NULL,
    disc_count         BIGINT NOT NULL,
    primary_type       TEXT,
    updated_at         BIGINT NOT NULL
);

CREATE INDEX releases_release_group ON releases (release_group_mbid);

CREATE TABLE tracks (
    id             BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    mbid           TEXT    NOT NULL UNIQUE,
    release_mbid   TEXT    NOT NULL REFERENCES releases (mbid) ON DELETE CASCADE,
    recording_mbid TEXT    NOT NULL,
    disc           BIGINT NOT NULL,
    position       BIGINT NOT NULL,
    title          TEXT    NOT NULL,
    artist_credit  TEXT    NOT NULL,
    length_ms      BIGINT,
    UNIQUE (release_mbid, disc, position)
);

CREATE INDEX tracks_recording ON tracks (recording_mbid);

CREATE TABLE root_folders (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    path       TEXT    NOT NULL UNIQUE,
    created_at BIGINT NOT NULL
);

CREATE TABLE requests (
    id                 BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind               TEXT    NOT NULL CHECK (kind IN ('album', 'track')),
    release_group_mbid TEXT,
    recording_mbid     TEXT,
    release_mbid       TEXT,
    edition_locked     BIGINT NOT NULL DEFAULT 0,
    title              TEXT    NOT NULL,
    artist_credit      TEXT    NOT NULL,
    status             TEXT    NOT NULL DEFAULT 'resolving'
                       CHECK (status IN ('resolving', 'wanted', 'searching', 'needs_review', 'downloading',
                                         'importing', 'partial', 'imported', 'failed')),
    last_error         TEXT,
    created_at         BIGINT NOT NULL,
    updated_at         BIGINT NOT NULL
);

CREATE INDEX requests_status ON requests (status);

CREATE TABLE request_tracks (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_id  BIGINT NOT NULL REFERENCES requests (id) ON DELETE CASCADE,
    track_mbid  TEXT    NOT NULL,
    status      TEXT    NOT NULL DEFAULT 'wanted'
                CHECK (status IN ('wanted', 'needs_review', 'queued', 'downloading', 'paused',
                                  'importing', 'imported', 'failed')),
    download_id BIGINT,
    file_id     BIGINT,
    last_error  TEXT,
    updated_at  BIGINT NOT NULL,
    UNIQUE (request_id, track_mbid)
);

CREATE INDEX request_tracks_status ON request_tracks (status);

CREATE TABLE providers (
    id             BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind           TEXT    NOT NULL CHECK (kind IN ('indexer', 'download_client', 'notifier')),
    implementation TEXT    NOT NULL,
    name           TEXT    NOT NULL UNIQUE,
    enabled        BIGINT NOT NULL DEFAULT 1,
    priority       BIGINT NOT NULL DEFAULT 25,
    settings       TEXT    NOT NULL DEFAULT '{}',
    created_at     BIGINT NOT NULL,
    updated_at     BIGINT NOT NULL
);

CREATE TABLE candidates (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_id   BIGINT NOT NULL REFERENCES requests (id) ON DELETE CASCADE,
    provider_id  BIGINT REFERENCES providers (id) ON DELETE SET NULL,
    source       TEXT    NOT NULL CHECK (source IN ('torrent', 'youtube')),
    track_mbid   TEXT,
    title        TEXT    NOT NULL,
    url          TEXT    NOT NULL,
    info_hash    TEXT,
    size_bytes   BIGINT,
    seeders      BIGINT,
    duration_ms  BIGINT,
    channel      TEXT,
    format       TEXT,
    score        BIGINT NOT NULL,
    rejections   TEXT    NOT NULL DEFAULT '[]',
    created_at   BIGINT NOT NULL
);

CREATE INDEX candidates_request ON candidates (request_id);

CREATE TABLE downloads (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_id   BIGINT NOT NULL REFERENCES requests (id) ON DELETE CASCADE,
    candidate_id BIGINT REFERENCES candidates (id) ON DELETE SET NULL,
    client       TEXT    NOT NULL CHECK (client IN ('qbittorrent', 'ytdlp')),
    provider_id  BIGINT REFERENCES providers (id) ON DELETE SET NULL,
    track_mbid   TEXT,
    external_id  TEXT,
    title        TEXT    NOT NULL,
    status       TEXT    NOT NULL DEFAULT 'queued'
                 CHECK (status IN ('queued', 'downloading', 'paused', 'completed', 'importing',
                                   'imported', 'failed')),
    progress     BIGINT NOT NULL DEFAULT 0,
    size_bytes   BIGINT,
    output_path  TEXT,
    error        TEXT,
    created_at   BIGINT NOT NULL,
    updated_at   BIGINT NOT NULL
);

CREATE INDEX downloads_status ON downloads (status);

CREATE TABLE files (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    root_id     BIGINT NOT NULL REFERENCES root_folders (id) ON DELETE CASCADE,
    path        TEXT    NOT NULL UNIQUE,
    size_bytes  BIGINT NOT NULL,
    mtime_ms    BIGINT NOT NULL,
    track_mbid  TEXT,
    format      TEXT    NOT NULL,
    duration_ms BIGINT,
    created_at  BIGINT NOT NULL,
    updated_at  BIGINT NOT NULL
);

CREATE INDEX files_track ON files (track_mbid);

CREATE TABLE blocklist (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source     TEXT    NOT NULL,
    key        TEXT    NOT NULL,
    title      TEXT    NOT NULL,
    reason     TEXT    NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE (source, key)
);

CREATE TABLE history (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_id BIGINT REFERENCES requests (id) ON DELETE SET NULL,
    event      TEXT    NOT NULL,
    message    TEXT    NOT NULL,
    data       TEXT    NOT NULL DEFAULT '{}',
    created_at BIGINT NOT NULL
);

CREATE INDEX history_created ON history (created_at);

CREATE TABLE users (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username      TEXT    NOT NULL UNIQUE,
    password_hash TEXT    NOT NULL,
    role          TEXT    NOT NULL DEFAULT 'admin' CHECK (role IN ('admin', 'user')),
    created_at    BIGINT NOT NULL
);

CREATE TABLE sessions (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id    BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    token_hash TEXT    NOT NULL UNIQUE,
    expires_at BIGINT NOT NULL,
    created_at BIGINT NOT NULL
);
