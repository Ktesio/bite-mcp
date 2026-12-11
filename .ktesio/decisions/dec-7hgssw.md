+++
id = "dec-7hgssw"
kind = "decision"
title = "The Mail disk reader lives in the Swift package beside the Messages reader, and Rust asks the worker for its state"
created = "2026-12-11"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift", "crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/index.rs"]
tags = ["mail", "deps", "schema", "architecture"]
subject = "mail-disk-reader-location"
+++

Taken on 2026-12-11 while building int-bc6pqk, under Islam's "OK let's do that" to the Mail-from-disk design (dec-wchc5x, dec-bjyev8). The Rust crates have no SQLite binding and a new dependency (rusqlite with its C library) would be a heavy, hard-to-undo addition for one reader; the Messages reader already opens chat.db read-only through the system libsqlite3 in BiteCrawlCore, and both the helper and the crawl worker link that package. So the recognizer, the locator of Mail's folder and the read-only open live in `BiteCrawlCore/MailDisk.swift`. The recognizer's layouts are data (a table of required tables and columns per named layout), so a layout learned from the real probe output is a data change. `bite-crawl --mail-disk-probe [--schema]` prints the state token (`ready`, `no_access`, `not_found`, `unknown_schema`) and, with `--schema`, only table names, column names, row counts and query timings. The worker records the state it saw as `mail_disk` in crawl-state.json at the start of every pass (before any Apple Event, so it is there while Mail is closed), preserved by every write like `mirrors`; `bite index status` reads that (the indexer's own access). `bite doctor` also runs the probe as a child of the doctor process (the terminal's access, which says so), and `bite doctor --mail-disk` prints the schema report for a person to share. Over a Rust reader: the dependency; over reading the database from the helper per call: the process model is qst-9mkz9a's to settle, not this part's.
