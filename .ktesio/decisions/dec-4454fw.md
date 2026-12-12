+++
id = "dec-4454fw"
kind = "decision"
title = "A partial .emlx is served when it holds the text; emptied parts and their header sizes count only in partial files"
created = "2026-12-12"
links = ["implements:int-x6p2nj", "depends_on:asm-r7d5kp"]
supersedes = ["dec-s00j2e"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "docs/protocol.md"]
tags = ["mail", "contract"]
+++

Supersedes dec-s00j2e after the slice review. `MailEmlxLocate.message(_:partial:)` stays the one place that decides what bytes serve, for `mail.disk_message_get` and the crawl's bodies. A partial file is served when its body is non-empty and no text part was emptied out: `MailEmlxMessage.bodyEmptied` is true for an emptied text/plain part, and for an emptied text/html part unless plain text stands beside it in the same multipart/alternative (a list footer elsewhere in the message must not stand in for the message). `MailEmlx.parse(_:partial:)` reads `X-Apple-Content-Length` only for a partial file: in a full file the header is the sender's own. A value over 4 GiB is ignored.

This also amends the older records that said a partial file always falls back: int-p4r0ks#ac2 (now: a partial file without the text, a missing file or a message not downloaded falls back), the `partial` sentence of dec-2ked01, and the probe's `reason` in dec-5v7xps (null for a partial file, which the probe cannot judge without reading it). Why the change: on a real Mac most inbox files are partial and hold the text, so refusing them sent nearly every `get` to Apple Events.
