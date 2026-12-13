+++
id = "dec-kkhr7f"
kind = "decision"
title = "The Messages source hands messages over in (date, ROWID) pages of 2000, and a date below 1e11 is seconds"
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-bmva90", "depends_on:dec-agt5y6"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MessagesMirror.swift", "docs/protocol.md"]
tags = ["messages", "unattended"]
subject = "messages reader paging and dates"
+++

Taken without asking on 2026-12-09, building tsk-sp8y5t. `MessagesSource` has `messages(afterMs:)` and `forEachPage(afterMs:_:)` (a default hands the whole list over as one page); the mirror reads through `forEachPage` and stages each page in batches of 500, so a long history never sits in memory. `ChatDatabase` pages by keyset on (message.date, ROWID), 2000 rows a page, one prepared statement re-bound per page. chat.db dates are Apple nanoseconds since 2001-01-01; a stored value with magnitude below 1e11 is seconds (macOS before High Sierra), and `AppleDate` converts both ways (Unix ms <-> Apple ns, and Unix ms -> Apple seconds rounded down). The cutoff (`watermark_ms` less five minutes, the Notes rule `NotesDelta.cutoff`) is compared in both units in SQL, so a database of either kind (or a mixed one) skips the older rows at the query: rows before the cutoff are never handed back by SQLite (the `onRowRead` hook a test counts with sees none). A message joins to its lowest chat_id when it sits in several chats.
