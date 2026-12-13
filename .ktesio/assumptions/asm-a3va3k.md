+++
id = "asm-a3va3k"
kind = "assumption"
title = "message_get on disk verifies mailbox and account by name; fallback reply carries apple_events"
created = "2026-12-12"
links = ["implements:int-p4r0ks"]
paths = ["crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-mcp/src/maildisk.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift"]
confidence = 0.8
leash = 2
+++

mail.disk_message_get checks mailbox (case-insensitive name) and account (the row's mailbox-url account id resolved to a name through a new public MailDiskReader.accountName(id:), and MailEmlxFile.accountID) and falls back unsupported on a mismatch, so a same-named INBOX of another account is never answered. body_truncated is added only when true; date_received prefers the Received header over the row. Six tokens (partial, missing, unreadable, malformed, too_large, truncated) join the closed set; mail_message_get's Apple Events fallback reply gets source apple_events like accounts and mailboxes.
