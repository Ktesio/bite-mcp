+++
id = "dec-4p1wnn"
kind = "decision"
title = "bite daemon probe --ask also asks for Calendar, Reminders and Contacts, in Mirrors.askForAccess only; doctor --fix..."
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-b3hffa", "depends_on:dec-83tkc1", "depends_on:dec-s30me3"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/CrawlAccessTests.swift", "crates/bite-mcp/src/probe.rs", "crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/tests/login_item.rs", "docs/permissions.md"]
tags = ["unattended", "permissions", "tcc"]
+++

...runs it for a mirror that needs permission

Taken without asking on 2026-12-09 to close a review gap: the crawl's mirrors only read authorization state (MirrorAccess), so nothing asked for Calendar, Reminders or Contacts as the indexer and they read `needs_permission` forever. `Mirrors.askForAccess()` is the only place a request*Access call appears in BiteCrawlCore: it asks only a source whose status is notDetermined (a decided one is only reported), each under `withDeadline(300)`, and returns whether each mirror may now read its source as MirrorAccess reads it. main.swift calls it only inside `if probeMail {` behind `askRequested`, after the Mail ask, and adds `"mirrors": {calendar, reminders, contacts}` booleans to the line (absent without --ask). probe.rs `verdict_from` passes `mirrors` on only when it is an object of exactly those three booleans; it never changes `granted`, the exit code or the `access-granted` stamp, which stay Mail's. `bite doctor --fix` reads the crawl state's `mirrors` record (reason as a token via index::is_reason_token) and, for each mirror whose reason is `needs_permission`, runs the same launchd probe (or the `bite daemon install` hint) and opens Privacy_Calendars / Privacy_Reminders / Privacy_Contacts, deduped with the apps' panes; Privacy_Automation only for a Mail block. Its stderr names the dialogs to expect. A mirror needing permission is not a problem for the exit code (the status reports it as coverage); no doctor JSON key was added. Tripwires: Swift testNoMirrorAsksForAccess counts the five request calls inside askForAccess and none elsewhere; testOnlyTheExplicitAskReachesTheMirrorsAsk pins the call behind --ask.
