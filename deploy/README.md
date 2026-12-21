# Deploying fanfarr

```sh
cp .env.example .env    # edit paths, PUID/PGID
docker compose up -d
```

Open http://localhost:8687.

| Path in container | Purpose |
|---|---|
| `/config` | database (SQLite), cache, logs, updated `yt-dlp` in `/config/bin` |
| `/data/torrents/music` | qBittorrent download directory |
| `/data/media/music` | music library |

Keep `torrents/` and `media/` on the same filesystem: fanfarr hardlinks completed torrents into
the library so seeding continues without using double the space.

Optional services are enabled with compose profiles: `qbittorrent`, `prowlarr`, `postgres`.
To use an existing Postgres, set `FANFARR_DATABASE_URL=postgres://user:pass@host:5432/db`.
