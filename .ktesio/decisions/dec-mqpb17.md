+++
id = "dec-mqpb17"
kind = "decision"
title = "No-body: ingest is the guarantee, marker removed only on explicit false, live crawl stopped"
created = "2026-12-12"
supersedes = ["dec-41zsv7"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-index/src/lib.rs", "crates/bite-mcp/src/cli.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-core/src/registry.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "PRIVACY.md", "CHANGELOG.md", "docs/protocol.md"]
+++

Restates dec-41zsv7 after the second release review of tsk-p16wt0 (findings 4, 5, 6, 7). (1) While `<data-dir>/mail-no-body` exists every ingest (`ingest_pending` and the opportunistic `ingest_pending_if_due`) calls `bite_index::ingest_staged_with(..., ingest_options())`, and `IngestOptions { mail_without_content: true }` writes every `app == "mail"` record with `content: None`, whatever staged it (a crawl already running, a batch staged before, an older worker). (2) `index_rebuild` changes the choice only on a boolean: `no_body: true` writes the marker, `no_body: false` (CLI `bite index rebuild --with-body`, new, conflicts with `--no-body`) removes it; absent or non-boolean leaves it (`body_choice`). (3) `no_body: true` stops a live crawl first with the cancel facility (`stop_crawl`: SIGTERM, up to ~3 s, pidfile removed) and adds `stopped_crawl {pid, stopped}` beside `started`. (4) `index wipe` takes the spawn lock best-effort, stops a live crawl the same way before removing any file, and adds `crawl_still_running` (pid) and a `note` when it could not. (5) Swift: with bodies off a changed row is staged title-only (its indexed body dropped), not held; with bodies on a changed row with a missing file is still held. `cancel` now goes through `stop_crawl` with the same replies.
