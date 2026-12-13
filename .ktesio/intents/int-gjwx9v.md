+++
id = "int-gjwx9v"
kind = "intent"
title = "Mail's metadata reads come straight from Mail's own database, in milliseconds, with the Mail app closed"
created = "2026-12-11"
tags = ["confirmed", "mail", "public-api"]
+++

Why: `mail_messages_search`, `mail_mailboxes_list` and `mail_accounts` go through Apple Events, which need Mail running and take seconds to minutes. Reading Mail's database directly (dec-wchc5x, dec-bjyev8) answers in milliseconds and needs no running Mail. For anyone searching mail through an agent.
Out of scope: bodies and attachments (the next part); the index; any write.
ac1: with the probe `ready`, these three tools are answered from the disk reader with the same JSON shape and field meanings as the Apple Events path, plus `source: "disk"`: a shape-parity test over fixture databases compares the two paths' keys and types.
ac2: each of no access, unknown schema, a database that cannot be opened and a query error falls back to the Apple Events path for that call, with `source: "apple_events"` and a reason token; one test per case, none of them an error to the caller.
ac3: with Mail not running the disk path still answers and nothing launches Mail: a test whose stand-in fails on any Apple Event or app launch passes.
ac4: every filter keeps its meaning (from, to, subject, mailbox, account, unread, flagged, a date range, limit, skip and the total), each pinned against a fixture with known rows; on a fixture of 100,000 messages the search's query plan uses an index (EXPLAIN QUERY PLAN, no full scan of the messages table for an indexed filter) and examines a bounded number of rows.
ac5: nothing is written: the fixture's bytes and mtime are unchanged and no -wal, -shm or -journal file appears; a database held open by another connection with an active write transaction is read without error or lock.
