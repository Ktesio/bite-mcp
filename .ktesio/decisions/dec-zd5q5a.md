+++
id = "dec-zd5q5a"
kind = "decision"
title = "envelope-v1 is verified on macOS 27: Mail's Envelope Index has the tables and columns the reader uses"
created = "2026-12-11"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift"]
tags = ["mail", "schema", "confirmed"]
subject = "mail-disk-layout"
+++

On 2026-12-11 Islam ran the read-only probe (`bite-crawl --mail-disk-probe --schema`) in a Terminal with Full Disk Access on a Mac with about 600,000 messages: state `ready`, layout `envelope-v1`, 117 mailboxes, count in 859 ms. The `messages` table has ROWID, message_id, sender and subject as foreign keys (addresses, subjects), subject_prefix, date_sent, date_received, mailbox, read, flagged, deleted and more; `recipients` has message, address, type, position; `mailboxes` has url, total_count, unread_count; the Accounts database is separate (names are not in the envelope index). The layout's required set was widened to what the reader uses (part 2). Still unverified on a real Mac: that dates are unix seconds, that recipients.type 0 is To, that the message id equals the scripting id, that subject_prefix includes its trailing space, that ROWID order follows account order, and the Accounts4.sqlite schema (ZACCOUNT).
