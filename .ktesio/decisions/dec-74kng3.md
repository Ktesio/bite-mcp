+++
id = "dec-74kng3"
kind = "decision"
title = """Verified on a real Mac: the Mail Automation dialog from bite doctor --fix names "bite", the indexer's program"""
created = "2026-12-11"
paths = ["crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/probe.rs"]
tags = ["confirmed", "permissions", "tcc", "verified"]
subject = "doctor-fix-dialog-attribution"
+++

Observed on 2026-12-11 on Islam's Mac (macOS 27.2.1), bite 0.6.1 installed from crates.io over 0.3.0 with the indexer registered through `bite daemon install`. The indexer's crawl was `blocked` with `needs_permission` (`mail_automation:-1744`, macOS never asked); the worker raised no dialog by itself. `bite doctor --fix` opened the Automation pane and had launchd run `bite daemon probe` as the job `dev.ktesio.bite.indexer.probe`; the dialog Islam saw named "bite" (not Terminal or another app); after he allowed it the probe wrote the `access-granted` stamp, the next worker started at once (a running crawl, `alive: true`), and the block lifted with no further command. This settles the assumption behind dec-83tkc1, dec-5gk1kr and asm-kh9pbn (the grant lands on the program launchd runs, which is the indexer's `bite`, because `launchctl submit` runs it outside the terminal's responsibility chain). Still unobserved: the Calendar, Reminders, Contacts and Notes dialogs, Full Disk Access for Messages, and what a `bite mcp` server's host app needs for direct Mail disk reads (qst-9mkz9a).
