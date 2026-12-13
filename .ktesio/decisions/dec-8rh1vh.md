+++
id = "dec-8rh1vh"
kind = "decision"
title = "What bite index status prints names no local path, mailbox or account; a heartbeat that does not say who started the..."
created = "2026-12-08"
links = ["implements:int-6e1r07"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/login_item.rs", "PRIVACY.md", "docs/protocol.md"]
tags = ["unattended", "privacy", "status", "security"]
+++

...daemon is not by hand

Taken without asking on 2026-12-09, on the findings of the four review lenses of the status slice. The status reaches every client, agents included, so `window`, the tick's error, `last_errors` and the hint go through one scrub: every word that names a file (starts with `/` or `~`, or holds two slashes) reads `<path>`, whitespace collapses, the text is cut (240; the hint's tick error 160). A bulk job's `window` is null, since it can name a mailbox and an account. A mirror's reason is passed on only as `[a-z_]{1,32}`, else `unknown`. The crawl state and the heartbeat are read only as plain files of at most 1 MiB, never through a link. `by_launchd` is an Option: a heartbeat written before the field says nothing, which reads as not by hand, because naming a healthy launchd daemon as run by hand sends a person to uninstall it and makes `bite doctor` exit 2. A mirror that synced more than the refresh interval ago with no crawl alive reads `stale`, as Mail does. `crawl_due_at` keeps what `decide` had: a failing crawl past its backoff starts, and the watermark is not a second gate. Left as they are: a watermark more than an interval ahead of the clock reads `stale` with age 0 (a wrong clock, bounded), and a daemon double-forked from a shell reads as launchd's (the label gates nothing).
