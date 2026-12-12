+++
id = "dec-16gw2q"
kind = "decision"
title = "A message's file is served only when its headers prove it is the row's; both file numbers, computed paths only"
created = "2026-12-12"
links = ["depends_on:int-x6p2nj", "depends_on:asm-w472g6"]
supersedes = ["dec-c86e8q", "dec-znfqap"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "docs/protocol.md"]
tags = ["mail", "safety", "format"]
+++

The current rule for locating a message's `.emlx`, restated whole after the slice review (supersedes dec-c86e8q and dec-znfqap).

Numbers: `messages.remote_id` (when > 0), then ROWID, distinct. Mail uses both within one mailbox, seen on a real macOS 27 Mac. Paths: only the computed `Data/<digits>/Messages/<n>[.partial].emlx` under each store folder of the mailbox; no folder search, so an attachment or a stale copy elsewhere is never read. A full and a partial file of one number are both candidates.

Proof, in `MailEmlxLocate.fetch`, the one place for `mail.disk_message_get` and the crawl's bodies: when the stored Message-ID (`message_global_data.message_id_header`, optional, joined on `messages.global_message_id`) and the file's are both non-empty they must be equal (the id inside `<...>`, case aside), and the file is still refused when its date and From address both contradict the row, because a Message-ID is the sender's to write. With no Message-ID on a side, the date (within 1 s of `date_sent`), the From address and the subject must all agree. Full files are tried first. Nothing proven is `missing`, unless a candidate could not be checked, whose token then stands.

Residual risk, accepted: two messages of one sender, subject and second with no Message-ID, one's row id equal to the other's uid, the right file absent.
