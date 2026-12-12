+++
id = "asm-5j0fsa"
kind = "assumption"
title = "Disk search scope: names read on every search, any-depth name match, per-mailbox page merge"
created = "2026-12-12"
links = ["implements:asm-pc2kwm"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-core/src/registry.rs", "docs/protocol.md"]
confidence = 0.7
leash = 3
+++

Calls made without asking while building asm-pc2kwm in tsk-p16wt0. (1) `MailDiskReader.targetMailboxes` now reads the Accounts database on every search (it used to only with an `account` filter), so unresolved mailboxes can be skipped; when mailboxes exist and no account resolves at all (Accounts database missing or unreadable) the search is `account_names_unavailable` (a fallback to the index / Apple Events, never an error to the caller), matching the crawl's rule. Previously an unfiltered search worked without the Accounts database. (2) A named mailbox matches every mailbox whose last decoded path component equals it without case, at any depth (a nested `Projects/INBOX` is included in `mailbox: INBOX`); the old top-level-first rule is gone. (3) With more than one target mailbox the page is one statement per mailbox (each its newest `skip + limit` rows through the (mailbox, date_sent) index, no sort) merged in Swift by (date_sent, ROWID) desc, NULL date lowest; one IN-list statement sorted all 100,000 fixture rows with joins (2.9M VM steps, 3 s). The exact count stays one statement over the IN list and walks every row of those mailboxes through the index (615,908 VM steps on the 100k fixture, 0 full-scan steps on messages); `skip_count` drops it (15,732). (4) Disk search results still carry no `account` key, so two INBOX hits are told apart only by id; adding it would be an additive shape change left for later.
