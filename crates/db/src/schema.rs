//! Table and column identifiers for `sea-query`. Mirrors `migrations/*`.

use sea_query::Iden;

#[derive(Iden, Clone, Copy)]
pub enum MbCache {
    Table,
    Key,
    Payload,
    FetchedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Releases {
    Table,
    Id,
    Mbid,
    ReleaseGroupMbid,
    Title,
    ArtistCredit,
    AlbumArtistMbid,
    Status,
    Country,
    Date,
    Formats,
    TrackCount,
    DiscCount,
    PrimaryType,
    UpdatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Tracks {
    Table,
    Id,
    Mbid,
    ReleaseMbid,
    RecordingMbid,
    Disc,
    Position,
    Title,
    ArtistCredit,
    LengthMs,
}

#[derive(Iden, Clone, Copy)]
pub enum RootFolders {
    Table,
    Id,
    Path,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Requests {
    Table,
    Id,
    Kind,
    ReleaseGroupMbid,
    RecordingMbid,
    ReleaseMbid,
    EditionLocked,
    Title,
    ArtistCredit,
    Status,
    LastError,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum RequestTracks {
    Table,
    Id,
    RequestId,
    TrackMbid,
    Status,
    DownloadId,
    FileId,
    LastError,
    UpdatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Providers {
    Table,
    Id,
    Kind,
    Implementation,
    Name,
    Enabled,
    Priority,
    Settings,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Candidates {
    Table,
    Id,
    RequestId,
    ProviderId,
    Source,
    TrackMbid,
    Title,
    Url,
    InfoHash,
    SizeBytes,
    Seeders,
    DurationMs,
    Channel,
    Format,
    Score,
    Rejections,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Downloads {
    Table,
    Id,
    RequestId,
    CandidateId,
    Client,
    ProviderId,
    TrackMbid,
    ExternalId,
    Title,
    Status,
    Progress,
    SizeBytes,
    OutputPath,
    Error,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Files {
    Table,
    Id,
    RootId,
    Path,
    SizeBytes,
    MtimeMs,
    TrackMbid,
    Format,
    DurationMs,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Blocklist {
    Table,
    Id,
    Source,
    Key,
    Title,
    Reason,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum History {
    Table,
    Id,
    RequestId,
    Event,
    Message,
    Data,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Users {
    Table,
    Id,
    Username,
    PasswordHash,
    Role,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Sessions {
    Table,
    Id,
    UserId,
    TokenHash,
    ExpiresAt,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum Jobs {
    Table,
    Id,
    Kind,
    PayloadJson,
    Status,
    Attempts,
    RunAt,
    LockedUntil,
    LastError,
    CreatedAt,
    UpdatedAt,
}
