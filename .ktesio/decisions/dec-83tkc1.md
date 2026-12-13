+++
id = "dec-83tkc1"
kind = "decision"
title = "bite doctor --fix opens the pane and has launchd run bite daemon probe; doctor exits 2 while a crawl is blocked"
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-b3hffa", "depends_on:dec-6vvs73"]
paths = ["crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/cli.rs"]
tags = ["unattended", "permissions", "tcc", "process"]
subject = "doctor fix runs the probe through launchd"
+++

Taken without asking on 2026-12-09, while nobody could answer. The grant lands on the process macOS holds responsible for the crawl, which is the indexer's program under launchd, not the terminal `bite doctor` runs in (its own Mail check tests the terminal). So `bite doctor --fix`, when the crawl is blocked for `needs_permission`, opens the Automation pane (`Privacy_Automation`) and asks launchd, through the launchctl at `launchctl_path()` (the same injected path as the login item's), to run `bite daemon probe` as a job of its own: `launchctl remove` of the probe label, then `launchctl submit -l <label>.probe -- <program> daemon probe`. `bite daemon probe` runs `bite-crawl --probe-mail --ask`, the one place a dialog may come from; it prints the verdict as JSON and exits. The indexer's next re-probe finds the grant and crawls. `bite doctor` exits 2 while the crawl state is `blocked` and no crawler is alive; a person who has not installed the indexer is told the probe ran as the terminal's identity instead. Full Disk Access cannot be asked at all: the fix opens the pane (the Notes and Messages part). Over a second launchd agent: a plist to install and remove for a one-off. `launchctl submit` is deprecated but works and takes no file; if a later macOS drops it the call fails loud, with the pane still opened.
