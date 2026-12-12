+++
id = "dec-7v8v6d"
kind = "decision"
title = "Disk search rows carry account; Apple Events lookup tries the mailbox in every account"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-core/src/registry.rs", "docs/protocol.md"]
+++

Taken in tsk-p16wt0 (findings 2 and 3). Each message of a `mail.disk_messages_search` answer carries `account` (the Accounts database name of its mailbox's account, or of the label mailbox it matched), an additive key the Apple Events rows do not have; settles point (4) of asm-5j0fsa. `MailBridge.findMessage` with `mailbox` and no `account` now scans every mailbox of that name in account order (`findMailboxes`) before `not_found`, so an id from a merged every-account search can be got, marked, moved, replied to or deleted. The follow-up tools' `account` param reads "account from the search result", and mail_messages_search's description says to pass `account` back with `mailbox`. A disk search whose count runs out of the budget after the page was read returns the page with no `count` and `truncated: true` (`MailDiskSearchResult.countStopped`) instead of the `query_error` fallback.
