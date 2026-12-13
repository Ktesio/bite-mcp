+++
id = "asm-x7g4rk"
kind = "assumption"
title = "The probe token names the check that failed: mail_automation for the permission check, mail_accounts for the account..."
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/CrawlAccess.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "docs/protocol.md"]
confidence = 0.7
leash = 2
+++

...listing

Taken without asking on 2026-12-09 while building tsk-sft57z. `probe` is `<name>:<code>`. The AEDeterminePermissionToAutomateTarget check writes `mail_automation:<code>`; a closed Mail, seen through NSRunningApplication without an Apple Event, writes `mail_automation:-600` (procNotFound, the answer the check itself gives for a closed app) so the Rust token shape `-?[0-9]{1,6}` holds and the code maps to the same reason; a listing refused after a grant writes `mail_accounts:<code>`; a check with no answer writes `none`. Over one name for both: the token is there to say which check failed. dec-39q2g1's example `mail_accounts:-1743` stays a valid token; a Rust reader should match the shape, not a fixed name.
