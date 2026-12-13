+++
id = "dec-3cp7eh"
kind = "decision"
title = "The Messages mirror keeps a ROWID cursor beside its date watermark and pages chat.db in ROWID order"
created = "2026-12-09"
links = ["depends_on:dec-agt5y6", "implements:int-zaz9hs"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MessagesMirror.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "docs/protocol.md"]
tags = ["messages", "unattended", "schema"]
+++

Taken without asking on 2026-12-09 in the review-fix round of slc-hcae65, deviating from dec-agt5y6 (date watermark only) and from dec-kkhr7f's (date, ROWID) keyset. `message.date` is the send time, not the insert time: iCloud backfill, a new Mac or an offline iPhone insert rows with old dates and new ROWIDs, which a date-only delta loses for good. So the `mirrors.messages` entry in crawl-state.json gains `cursor` (Int, additive; null until a page was staged): the highest message ROWID read and staged through. It is carried like `watermark_ms` across `pending` and passes that did not sync, but unlike it is advanced by any pass that staged a whole page, a timed-out one included (MirrorRun.advance after every batch of the page is written). `ChatDatabase` now pages by keyset on ROWID alone (2000 rows a page), so a cursor proves every row at or below it was read; the query reads `m.ROWID > cursor OR IFNULL(m.date,0) > cutoff` (MessagesDelta.plan). A pass with no cursor, a full crawl (`--full`), reads everything, so the cursor it leaves covers all rows below; a cursor above the store's max ROWID (chat.db replaced) reads everything. Only the messages entry has the key; the Rust status ignores it. Over a date-only watermark: it lost late rows, and a timed-out first pass restarted from zero every pass.
