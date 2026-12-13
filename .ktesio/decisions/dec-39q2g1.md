+++
id = "dec-39q2g1"
kind = "decision"
title = "A blocked crawl writes state blocked with a reason and a probe, and is not a failure"
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["unattended", "schema", "permissions", "status"]
subject = "blocked crawl state keys"
+++

Taken without asking on 2026-12-09, while nobody could answer. A crawl that cannot get access writes `crawl-state.json` with `state` `blocked`, a `reason` (`needs_permission`, `mail_not_running`; a word from one vocabulary the worker, the mirrors and the status share) and a `probe` (the probe that failed and its error code, for example `mail_accounts:-1743`), then exits after that one attempt. `failures` is left as it was: a block is a person's to fix, not a failing crawl, so it never engages the failure backoff or the eager-failure bound. `mail_unresponsive` is not a block: it keeps a bounded wait (the existing retry loop) and ends in `failed`, which counts. The status prints `reason` and `probe` only as tokens (`[a-z_]{1,32}` and `[a-z_]{1,32}:-?[0-9]{1,6}`), never the free `window` text, like dec-8rh1vh. Over writing the reason into `window`: that text is free, scrubbed and meant for people; a daemon and a status reading a word out of a sentence is what the mirror vocabulary was made to avoid.
