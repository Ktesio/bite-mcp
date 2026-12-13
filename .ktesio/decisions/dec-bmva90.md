+++
id = "dec-bmva90"
kind = "decision"
title = "The Messages mirror opens chat.db read-only through libsqlite3 and a refusal is full_disk_access"
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-d5nwnj", "depends_on:dec-erw75h"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "crates/bite-mcp/swift/Package.swift"]
tags = ["unattended", "messages", "permissions", "privacy"]
subject = "messages mirror source"
+++

Taken without asking on 2026-12-09, while nobody could answer. The worker reads `$HOME/Library/Messages/chat.db` (HOME as the process has it, so a test sets a temporary HOME over a fixture database) through the system libsqlite3 (`import SQLite3`), opened read-only (`SQLITE_OPEN_READONLY`; no write, no -wal checkpoint of its own), over the helper's `/usr/bin/sqlite3` child process: no second binary to find, rows bound as parameters, and a reader that stays inside one process. A database that cannot be opened for want of Full Disk Access (EPERM or SQLITE_CANTOPEN on a file that exists) is `full_disk_access`, a missing file is `read_failed`; macOS has no way to ask, so `bite doctor --fix` only opens the Full Disk Access pane. One record per message: app `messages`, id the message's guid, container the chat's identifier, title the chat's display name or identifier, participants the sender handle (or `me`), content the text (from `text`, else the plain text recovered from the `attributedBody` blob), `start_ms` and `updated_ms` the message date (Apple's nanoseconds since 2001-01-01 converted to Unix milliseconds), props `is_from_me` and the service. Over reading rows through the helper's CLI: it prints text a delimiter can break.
