+++
id = "dec-c86e8q"
kind = "decision"
title = "A message's file is tried under remote_id and ROWID and served only when its headers prove it is the row's"
created = "2026-12-12"
links = ["depends_on:int-x6p2nj", "depends_on:asm-w472g6", "depends_on:dec-znfqap"]
supersedes = ["dec-vhd3hr"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxCensus.swift", "docs/protocol.md"]
tags = ["mail", "safety", "format"]
+++

Supersedes dec-vhd3hr. Measured on a real macOS 27 Mac: within one inbox Mail names some messages' files by messages.remote_id (the IMAP uid) and others by messages.ROWID, so remote_id-when->0 was wrong, and a file found by one number can be another message's. Rule: the candidate numbers are remote_id (when > 0), then ROWID, distinct (`MailEmlxLocate.fileNumbers`); an IMAP row with remote_id 0 tries its ROWID too. Each is looked for only at its computed path under each store folder of the mailbox (dec-znfqap's no-search rule stands). `MailEmlxLocate.fetch` is the one place a file is accepted, used by `mail.disk_message_get` (`MailDiskReader.emlx`) and the disk crawl's bodies (`MailDiskCrawl.fileBodies`): it reads the candidates, full files first, and returns the first whose top headers (`MailEmlx.identity`, parser bounds) satisfy `MailEmlxIdentity.matches` (asm-w472g6: stored and file Message-ID decide when both non-empty, else Date within 1 s of date_sent and From address == sender address, all present). The stored Message-ID is `message_global_data.message_id_header` joined `message_global_data.ROWID = messages.global_message_id`, detected at run time (`MailDiskReader.hasStoredMessageID`), never a required layout column. dec-znfqap's "the same name in two store folders is missing" is replaced: copies that both match are the same message. The crawl record key stays ROWID. The `--emlx` probe reads no bytes and reports whether any candidate exists.
