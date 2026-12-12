+++
id = "dec-vhd3hr"
kind = "decision"
title = "Mail names a message's .emlx file by messages.remote_id when it has one, else by ROWID"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift"]
tags = ["schema"]
subject = "mail-emlx-file-number"
+++

Measured on Islam's Mac (macOS 27, IMAP accounts) with `bite-crawl --mail-disk-probe --emlx-census` on 2026-12-12: of the 10 newest messages, none had a file named `<ROWID>.emlx` anywhere under V<n>; 7 had `<remote_id>.emlx` in the Data/<floor(remote_id/1000) digits, least significant first>/Messages folder; the other 3 (remote_id 508-510) had no file, read as not downloaded. So the file number is remote_id when > 0, the digit folders come from the same number, and ROWID is used only when remote_id is NULL or 0 (local mailboxes, unverified). This corrects the file-name assumption asm-kmhj1p; the folder layout in it held. remote_id is now a required column of envelope-v1. Still unverified on a real Mac: that the Apple Events message id equals ROWID (Mail answered no Apple Event within 30 s there), and that a file found by the computed path is the message's own when two store folders hold the same uid.
