+++
id = "dec-mn1are"
kind = "decision"
title = "Disk search of a named mailbox includes Gmail-labelled messages (optional labels table)"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "docs/protocol.md", "CHANGELOG.md"]
+++

Taken in tsk-p16wt0 (release-audit round 2, finding 1). Mail keeps the messages of a label mailbox (Gmail INBOX and user labels) in the source mailbox (All Mail) and lists membership in `labels(message_id, mailbox_id)`. `MailDiskReader.hasLabels` detects the table at run time (both columns), never a required layout column, like message_global_data. A search with a `mailbox` (the CLI default INBOX included) reads, per target mailbox, its own (mailbox, date_sent) range and a second statement `labels l CROSS JOIN messages m` with `l.mailbox_id = ?` and `m.mailbox NOT IN (targets)`, each `skip + limit` newest, merged in Swift by (date_sent, ROWID) desc and deduplicated by row id; a labelled row is reported under the target (label) mailbox and its account. The count is COUNT(*) over the physical IN list plus COUNT(DISTINCT m.ROWID) over the labelled rows not physically in a target, so each message counts once. With no `mailbox` the labels are not read: one row per message under its physical mailbox. `mail.disk_message_get` with `mailbox` (and `account`) accepts the physical mailbox or any label mailbox (`MailDiskReader.labelMailboxes(rowid:)`) and reports the matched mailbox. Mailbox unread counts in mailboxes_list are left as they are. Measured on a 100k Gmail-shaped fixture (5,000 labelled into INBOX): 29 statements, 277,427 VM steps, 19 full-scan steps (schema only); page alone 207,394.
