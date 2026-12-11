+++
id = "dec-bjyev8"
kind = "decision"
title = "The disk reader trusts a layout only after a runtime schema check, and every other case falls back to Apple Events"
created = "2026-12-11"
paths = ["crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore"]
tags = ["mail", "public-api", "security", "privacy", "schema"]
subject = "mail-disk-schema-and-fallback"
+++

Taken on 2026-12-11 with Islam's choice of a runtime schema check over a list of known macOS versions. Mail's database layout is private and changes between macOS versions (the folder is `V10` on current releases and has differed before), so the reader never assumes one. A pure recognizer reads the table and column names from the opened database and maps them to a named layout whose required columns it finds (extra tables and columns do not fail it), or to `unknown_schema`. The disk path serves a request only when the probe says `ready`; no access to the folder (`no_access`, Full Disk Access), no Mail folder (`not_found`), an unknown layout, a database that cannot be opened, a query error, or a message file that is partial, missing or malformed each fall back to the existing Apple Events path for that request, and the reply says which (`source: "disk"` or `"apple_events"` and a reason token, never a path or account name). The reader never launches Mail, and it opens everything read-only, creating no file beside Mail's own. `bite doctor` and `bite index status` report `mail_disk` as `ready`, `no_access`, `not_found` or `unknown_schema`; a fallback is not a problem for the exit code. The real layout on macOS 27 is learned from a read-only probe Islam runs in a Terminal that has Full Disk Access, which prints table names, column names, counts and timings and no value.
