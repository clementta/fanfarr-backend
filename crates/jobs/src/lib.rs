//! Job queue backed by the `jobs` table (claimed with `UPDATE … RETURNING`), per-kind concurrency
//! limits, scheduler and graceful interruption/resume. See ADR 0007 and ADR 0008.
