+++
id = "dec-wpdk8g"
kind = "decision"
title = "The worker asks whether it may talk to Mail with a call that cannot raise a dialog"
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-b3hffa"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailAE.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift"]
tags = ["unattended", "permissions", "tcc", "security"]
subject = "non-prompting probe"
+++

Taken without asking on 2026-12-09, while nobody could answer. Before any script, the worker calls `AEDeterminePermissionToAutomateTarget` for Mail with `askUserIfNeeded` false: the one call that answers without a dialog. `-1743` (refused) and `-1744` (not asked yet: a prompt would come on first use) are both `needs_permission`, because a background process must not be the one that asks; `-600` is `mail_not_running`; a timeout or any other answer is `mail_unresponsive`. The mapping is one pure Swift function over the code, pinned by a table test, and mirrors use the same words. `askUserIfNeeded` true exists in one place only: the `--ask` flag of `bite-crawl --probe-mail`, which only `bite daemon probe` (run through `bite doctor --fix`) passes. A source tripwire in the Swift tests and one in the Rust tests fail on a dialog-raising call anywhere in the worker's or the daemon's probe paths. Over running a script and reading the error: a script against an app that has not been asked yet shows the dialog.
