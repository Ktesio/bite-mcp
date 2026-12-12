+++
id = "dec-8h1r5d"
kind = "decision"
title = "The disk pass keeps a versioned binary snapshot of the horizon's live rows, the watermark inside it"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift"]
tags = ["mail", "format"]
+++

Taken without asking while building tsk-a763qz, the concrete form of asm-et278n. `<data dir>/mail-disk-snapshot.bin`, born 0600 and replaced atomically: "BMDS", version 1, the watermark (rowid, date ms), a table of account names, then per live row of the horizon rowid, mailbox rowid, date sent seconds, account index and a flags byte (read, flagged, body tries), and an FNV-1a 64 checksum. At most `MailDiskCrawl.maxSnapshotRows` (1,000,000) rows, about 29 bytes each; more live rows in the horizon stops the pass as `too_many_rows` before anything is staged. A missing, short, long, other-version or bad-checksum file is no snapshot: the pass re-stages every live row once and emits no removal. The watermark (max ROWID known and its date) lives in the snapshot, so the two never disagree, and a read error, a failed write or a cancel leaves both as they were. A row the sweep does not see live is a removal unless its date left the horizon, then it is dropped silently. Account names are in the file so a removal can be keyed after its mailbox is gone.
