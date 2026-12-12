+++
id = "dec-x1g9va"
kind = "decision"
title = "A message's .emlx is taken only when its number names it unambiguously"
created = "2026-12-12"
supersedes = ["asm-kmhj1p"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift"]
tags = ["safety", "schema"]
subject = "mail-emlx-ambiguity"
+++

Restates the file rule after review of dec-vhd3hr and supersedes the old row-id assumption asm-kmhj1p (folder layout confirmed on a real Mac, file number wrong). The number is remote_id when > 0; the row id only outside IMAP; an IMAP row with no uid takes no file. A uid is unique only per mailbox and UIDVALIDITY, so the same name in two store folders of one mailbox is `missing`. The fallback search accepts a file only in a folder named Messages and never enters Attachments, because a sender chooses an attachment's name. Falling back is always preferred to returning another message's content. Still unverified on a real Mac: non-IMAP file naming, and that the Apple Events message id equals ROWID.
