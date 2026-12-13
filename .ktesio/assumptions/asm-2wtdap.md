+++
id = "asm-2wtdap"
kind = "assumption"
title = "Mail disk review-fix calls made without asking: stricter name whitespace, database inside its own V folder, and a..."
created = "2026-12-11"
links = ["implements:int-bc6pqk", "depends_on:dec-0dd86a"]
paths = ["crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift", "docs/protocol.md"]
tags = ["mail", "schema", "privacy"]
confidence = 0.75
leash = 3
+++

...residual Mail-start race

Made without asking in the int-bc6pqk review-fix round. (1) doctor's printable-name rule is stricter than the brief: besides printable ASCII 1..=128 with no quote, backtick, backslash or control character, a leading, trailing or doubled space also makes a name `<unprintable name>`, so a name never reads differently than it is. (2) Containment asks the resolved database to lie inside the resolved V<n> folder (not only inside Library/Mail), so a database linked to another version's folder is `not_found`. (3) A file check stalled past the deadline is left running on its thread, never waited for or cancelled. (4) The Mail-start race is narrowed, not closed: Mail is looked at before and after an immutable read through the running-applications list, so a Mail that starts, writes and quits inside that window, or a writer that is not Mail, is not seen (documented in docs/protocol.md). (5) MAIL_DISK_FRESH_MS is one hour (four crawl intervals) and the future tolerance is one crawl interval (CRAWL_DUE_MS).
