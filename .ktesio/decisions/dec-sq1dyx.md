+++
id = "dec-sq1dyx"
kind = "decision"
title = "The Mail disk probe prints one sorted-key JSON object, and crawl-state.json carries mail_disk as one of four tokens"
created = "2026-12-11"
links = ["implements:int-bc6pqk", "depends_on:dec-7hgssw", "depends_on:dec-bjyev8"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "docs/protocol.md"]
tags = ["mail", "schema", "contract"]
+++

Taken on 2026-12-11 while building tsk-bjqw62 (int-bc6pqk), for the Rust task that reads it. `bite-crawl --mail-disk-probe [--schema]` prints one JSON object, keys sorted, and exits 0 whatever the state: `state` (`ready`, `no_access`, `not_found`, `unknown_schema`), `layout` (the recognizing layout's name or null), `open_ms` (locate, open and read table/column names), `count_ms` (row counts; 0 when none taken), and with `--schema` only `tables`: every table but `sqlite_*`, sorted by name, each `{name, columns, rows}` with declared columns in order and `rows` null when that one count failed; an empty list when nothing could be read. Without `--schema` the key `tables` is absent and no count runs (the crawl's cheap probe). crawl-state.json's `mail_disk` holds the token: written by a crawl worker not filtered to one mailbox at its first write (probe before the first `running`), kept by every later write under writeState's lock; a bulk job, a filtered crawl or a process that began no pass copies the file's; a token outside the four is dropped, not carried; a probe that throws leaves the file's. Over a free-text reason: the Rust side maps tokens, never parses prose.
