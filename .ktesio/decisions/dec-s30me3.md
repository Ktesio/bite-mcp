+++
id = "dec-s30me3"
kind = "decision"
title = "The worker probes Mail with AEDeterminePermissionToAutomateTarget(askUserIfNeeded false) before any script"
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-b3hffa"]
supersedes = ["dec-wpdk8g"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailAE.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift"]
tags = ["unattended", "permissions", "tcc", "security"]
subject = "non-prompting probe"
+++

Restates dec-wpdk8g under the plan call's own words. Taken without asking on 2026-12-09, while nobody could answer. `-1743` (refused) and `-1744` (not asked yet) are `needs_permission`, `-600` is `mail_not_running`, a timeout or anything else is `mail_unresponsive`: one pure Swift function over the code, pinned by a table test, the same words for a failed mirror. `askUserIfNeeded` true exists only behind the `--ask` flag of `bite-crawl --probe-mail`, which only `bite daemon probe` passes; a source tripwire on each side (Swift tests, Rust tests) fails on a dialog-raising call in the worker's or the daemon's probe paths. Over running a script and reading the error: a script against an app that has not been asked yet shows the dialog.
