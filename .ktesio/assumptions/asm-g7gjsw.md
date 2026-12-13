+++
id = "asm-g7gjsw"
kind = "assumption"
title = "Real Envelope Index indexes labels(mailbox_id); reader skips the mailboxes.source check"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskFixture.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskMeasureTests.swift", "docs/permissions.md", "docs/setup.md"]
confidence = 0.6
leash = 2
+++

Calls made without asking in tsk-p16wt0. (1) The Gmail fixtures give `labels` a (message_id, mailbox_id) primary key and `labels_mailbox_id_index`; the measured bounds (no scan, ~277k VM steps for a 5,000-label INBOX on 100k) hold only if the real database has an index leading with mailbox_id. Without one, a named-mailbox search scans `labels` (bounded by the label rows, never the messages table). `bite doctor --mail-disk` names tables, not indexes, so it is not confirmed. (2) Apple's own join also requires `messages.mailbox = mailboxes.source` of the label mailbox; the reader does not (source is not a layout column), it only excludes rows physically in a target mailbox. (3) The labelled page sorts the label's members (temp B-tree) with subject and sender joined before the sort: bounded by the label's size, not the page. (4) `BITE_MAIL_DISK` reaches a crawl a `bite mcp` server spawns because Command inherits the environment; the docs say so.
