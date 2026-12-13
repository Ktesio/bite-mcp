+++
id = "dec-7vrpp2"
kind = "decision"
title = "The crawl worker writes a mirrors record into crawl-state.json on every pass, one entry per mirror with synced, its..."
created = "2026-12-11"
links = ["depends_on:int-6e1r07"]
supersedes = ["asm-gdnz6w"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "crates/bite-mcp/src/index.rs"]
+++

...time, its rows and a reason

Where status learns how each mirror went

Assumed: The crawl worker writes a `mirrors` record into crawl-state.json on every pass, one entry per mirror with synced, its time, its rows and a reason. This part fills it for the three mirrors that exist, with needs_permission, timeout, read_failed and write_failed; the permissions part adds its blocked reasons and the Notes and Messages part adds two entries to the same record. Restated from asm-qa6e60 on 2026-12-08 for `read_failed`, which the review of the record asked for: a read that stopped halfway used to pass as an empty list.
