+++
id = "asm-5d0pss"
kind = "assumption"
title = "Full Disk Access is read from the errno of stat and open and SQLite's CANTOPEN/PERM/AUTH on an existing chat.db; the..."
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-bmva90", "depends_on:dec-b3hffa"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MessagesMirror.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift"]
tags = ["messages", "permissions", "unattended"]
confidence = 0.75
leash = 2
+++

...probe's mirrors answer for messages is whether chat.db reads now

Taken without asking on 2026-12-09, building tsk-sp8y5t. The reader stats the path first: ENOENT/ENOTDIR is `missing` (read_failed); EPERM/EACCES (a TCC-closed ~/Library/Messages refuses even a stat) is `full_disk_access`. On a file that is there, `sqlite3_open_v2(SQLITE_OPEN_READONLY)` or any later step failing with SQLITE_CANTOPEN, SQLITE_PERM or SQLITE_AUTH, or with a system errno of EPERM/EACCES, is `full_disk_access`; any other SQLite error (not a database, no `message` table) is read_failed. A CANTOPEN from another cause on an existing file therefore reads as full_disk_access too. `Mirrors.askForAccess` (only behind `bite-crawl --probe-mail --ask`) asks nothing for Messages and reports `messages: ChatDatabase().isReadable()` beside the other sources; the Rust probe (`MirrorGrants`) still takes exactly three keys, so it reads no mirrors answer from a five-key line until the probe is widened (outside this Swift-only task). The mirror stops reading at the first batch it cannot write (write_failed).
