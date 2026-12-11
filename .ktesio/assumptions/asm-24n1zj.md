+++
id = "asm-24n1zj"
kind = "assumption"
title = "Mail disk probe edge rules chosen without asking: rowid, sqlite_* tables, version fallthrough, odd errno, immutable..."
created = "2026-12-11"
links = ["implements:int-bc6pqk", "depends_on:dec-bjyev8"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift"]
tags = ["mail", "schema", "unattended"]
confidence = 0.7
leash = 3
+++

...order

Calls made in tsk-bjqw62 the brief did not settle: (1) the recognizer counts a table's rowid as `ROWID` when a prepared `SELECT ROWID ... LIMIT 0` succeeds, even undeclared, while `tables` lists declared columns only (Mail may declare it or not); (2) `sqlite_*` tables are left out of the listing and the recognizer input; (3) the highest `V<n>` with a regular `MailData/Envelope Index` wins; a newer version folder that is refused is `no_access` (never fall back to an older, stale store), a missing one is skipped; (4) a stat or listing errno on `Library/Mail` other than EPERM/EACCES (EIO, ELOOP...) is `not_found`, and an open(2) errno other than those and ENOENT/ENOTDIR is `unknown_schema`; (5) on CANTOPEN the immutable URI is tried once, immediately, when Mail is not running, before the 200 ms plain retry; (6) busy timeout 2000 ms (Messages uses 5000) to keep the crawl-start probe cheap; (7) per-table column read failure (e.g. a virtual table whose module this SQLite lacks) gives that table no columns rather than failing the probe.
