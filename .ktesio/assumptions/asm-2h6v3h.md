+++
id = "asm-2h6v3h"
kind = "assumption"
title = "An emptied attachment's size is X-Apple-Content-Length scaled 3/4 for base64, line breaks counted as data"
created = "2026-12-12"
links = ["depends_on:asm-r7d5kp"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift", "docs/protocol.md"]
tags = ["mail", "format"]
confidence = 0.7
leash = 2
+++

Taken without asking in tsk-8ce6jv. Mail's X-Apple-Content-Length on an emptied part is read as the encoded byte count; whether it includes the base64 line breaks is unverified on a real Mac. The listed size is n/4*3 (+ remainder) for base64 and n for any other encoding, so it may run a few percent high if line breaks are counted. The value is read only when it is 1 to 18 ASCII digits with blanks around (MailEmlx.maxAppleLengthDigits), else the part's size is 0, so a hostile value cannot trap or overflow. A part counts as emptied when it carries the header and its body holds only blanks and line breaks; a header over a non-empty body is ignored.
