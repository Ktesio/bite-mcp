+++
id = "asm-kh9pbn"
kind = "assumption"
title = "bite daemon probe prints a verdict with words of its own when the worker gave none, and exits 2 for a missing bite-crawl"
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/src/probe.rs", "crates/bite-mcp/src/setup.rs", "docs/permissions.md"]
tags = ["unattended", "public-api"]
confidence = 0.75
leash = 3
+++

Made without asking. `bite daemon probe` prints `{"granted", "mail_automation", "reason"?, "probe"?}` on stdout in every case, so a script reads one shape: `mail_automation` is the worker's word (`authorized`, `no_accounts`, `denied_or_empty`) or the command's own: `not_installed` (no data-dir `bin/bite-crawl`; stderr names `bite install-helper --force`), `timed_out` (no answer within the 5-minute deadline; the worker is killed), `failed` (it could not run), `unknown` (anything else printed). All of these exit 2, not the 1 of a command error, as the task asked for the missing worker. `reason` and `probe` pass only as tokens and only when not granted. Also: `bite setup`'s note after a registration now says the indexer asks for no permission itself and names `bite doctor --fix`, since "macOS may now ask … Approve it" stopped being true once the worker stopped prompting.
