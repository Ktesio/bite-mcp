+++
id = "asm-qa6e60"
kind = "assumption"
title = "The crawl worker writes a `mirrors` record into crawl-state.json on every pass, one entry per mirror with s..."
created = "2026-12-08"
links = ["depends_on:int-6e1r07"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MirrorRecordTests.swift", "docs/protocol.md"]
tags = ["confirmed", "deps", "liveness", "permissions", "privacy", "process", "public-api", "release", "resilience", "schema", "scope", "security", "status", "tcc", "testing", "unattended", "ux"]
confidence = 0.75
leash = 2
+++

Where status learns how each mirror went

Assumed: The crawl worker writes a `mirrors` record into crawl-state.json on every pass, one entry per mirror with synced, its time, its rows and a reason. This part fills it for the three mirrors that exist, with needs_permission, timeout and write_failed; the permissions part adds its blocked reasons and the Notes and Messages part adds two entries to the same record
