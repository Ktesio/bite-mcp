+++
id = "dec-fngyqc"
kind = "decision"
title = "bite-crawl --probe-mail --ask prints `notes` in `mirrors`, and Notes automation is checked as `notes_automation`"
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-86v03a", "depends_on:dec-s30me3"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailAE.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "crates/bite-mcp/src/probe.rs"]
tags = ["unattended", "notes", "permissions", "protocol"]
+++

Taken without asking on 2026-12-09 while building tsk-f2t261. The `--probe-mail --ask` JSON line's `mirrors` object is keyed by every `MirrorSource`, so it now holds four booleans: `calendar`, `reminders`, `contacts`, `notes` (and `messages` when that mirror lands). `notes` is true when the non-prompting Notes automation check answers 0. Readers must accept the extra key: crates/bite-mcp/src/probe.rs `MirrorGrants::from_value` still requires exactly three keys and so reads this line's `mirrors` as no answer until the Rust task updates it. The Notes check is `MailAE.notesAutomationAccess()` (non-asking, -600 for a closed Notes without any Apple Event) with probe name `notes_automation`; the one asking twin, `MailAE.notesAutomationAccessAskingUser()`, is internal and called only from `Mirrors.askForAccess()`, which asks Notes only while Notes is running and its automation was never asked (-1744). Both go through the single `determinePermission(bundleID:askUserIfNeeded:deadline:)` that holds the one `AEDeterminePermissionToAutomateTarget` call; CrawlAccessTests pins five `determinePermission(` occurrences and two `askUserIfNeeded: true`.
