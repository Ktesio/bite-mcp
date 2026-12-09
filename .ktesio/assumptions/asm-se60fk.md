+++
id = "asm-se60fk"
kind = "assumption"
title = "A permission check that answers neither granted nor refused falls through to the account listing, as before the..."
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift"]
confidence = 0.65
leash = 2
+++

...check existed

Taken without asking on 2026-12-09 while building tsk-sft57z. The gate blocks at once on -1743, -1744 or -600 from the check, and on -1743/-1744 from the account listing itself. Any other answer from the check (a timeout, or a code raw Apple Events on macOS 27 might return) does not skip the listing: the listing decides, and a failure waits as `waiting_mail`. Over trusting the check alone: an odd TCC answer would otherwise stall every crawl for 24 h; the cost is that a check which timed out lets a script run, which could show the dialog only if TCC has never been asked and also failed to say so.
