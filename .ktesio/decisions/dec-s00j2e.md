+++
id = "dec-s00j2e"
kind = "decision"
title = "Whether a read .emlx is served is decided only by MailEmlxLocate.message(_:partial:)"
created = "2026-12-12"
links = ["implements:int-x6p2nj", "depends_on:asm-r7d5kp"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "docs/protocol.md"]
tags = ["mail", "contract", "schema"]
+++

Taken while building tsk-8ce6jv, settling asm-r7d5kp's rule in code. The locator no longer refuses a .partial.emlx: `MailEmlxLocate.fetch` and `MailDiskReader.emlx(rowid:)` read it and hand it on with `partial: true` (MailEmlxFile.partial). The one place that decides what bytes serve is `MailEmlxLocate.message(_:partial:)`, called by `mail.disk_message_get` (MailBridge) and the crawl's `MailDiskCrawl.fileBodies`: a full file is its parse (a refusal is the parser's token); a partial file is served only when its body is non-empty and `MailEmlxMessage.bodyEmptied` is false (no text/plain part, nor a text/html part when no plain part has text, that is empty and carries X-Apple-Content-Length), and is `partial` otherwise, a parser refusal included. Read errors of a partial file (unreadable, too_large, malformed path) keep their own tokens. Any new caller that turns .emlx bytes into a reply or a body must go through it, not `MailEmlx.parse`. A served partial adds `partial: true` inside `message`, beside `body_truncated`. The probe's `reason` is null for a partial file (it reads no bytes).
