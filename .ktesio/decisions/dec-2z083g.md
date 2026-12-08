+++
id = "dec-2z083g"
kind = "decision"
title = "indexer in bite index status is always there with one shape: installed, state, alive, by_hand, the heartbeat's..."
created = "2026-12-08"
links = ["implements:int-6e1r07"]
supersedes = ["dec-4hhm63"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "schema", "public-api", "status"]
subject = "indexer-status-fields"
+++

...fields and next

Taken without asking on 2026-12-08, while nobody could answer; restates dec-4hhm63 with what the status intent changes. `indexer` in `bite index status` is always there, with one shape for every reader. It keeps the heartbeat's fields beside `alive`: `last_tick_ms`, `age_ms`, `action`, `pid`, `version`, `crawl_started_ms`, `silent_failures` and `detail`, each null until a tick wrote a heartbeat. `alive` is still true when the heartbeat's pid is a live `bite daemon run`: read through ps from absolute paths, the executable's name and the adjacent arguments `daemon run` both required, cached for five seconds like the crawl probe, and reported alive when no probe could run. It gains `installed` (an agent is registered), `state` (`unavailable` with no launchd, `not_installed` with no agent, `starting` inside the 30 s after a registration, `not_running` after it with no daemon alive, and for a daemon that is alive `idle`, `running`, `blocked` or `backoff`), `by_hand` (the daemon that is alive was not started by launchd) and `next`. What dec-4hhm63 said about the key appearing only after a first tick no longer holds: a fresh install is the case a reader most wants explained. What `bite daemon status` prints stays its own object.
