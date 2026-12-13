+++
id = "dec-2nn2c0"
kind = "decision"
title = "The worker install shows in status as detail.install: installing is a wait (state as the gates say, next wait),..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-2bv5fr", "depends_on:dec-0z2t2q"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["unattended", "resilience", "install", "status"]
+++

...failed is blocked with an install-helper hint

Taken without asking on 2026-12-09 in tsk-08hwng, refining dec-2bv5fr. The heartbeat's `detail.install` is one word: `installing` while an install the daemon started is alive or starts this tick, `failed` while the last install ended with the worker still not Ready, absent otherwise; `bite index status` passes only those two words and reads anything else as `unknown`. `failed` makes `indexer.state` `blocked` (fed to `daemon_state` like a failed tick) and the hint, placed after "registered and not running"/"by hand" and before every source branch, says in one sentence with no path that the crawl worker cannot be installed: run `bite install-helper --force` and read its output. `installing` is not a block: the state reads as the gates say (`idle` when a crawl is due), and `indexer.next` is `wait` for both words, since no crawl starts until the worker is ready. The heartbeat file gains `install_failures` (serde default, left out when 0 so a healthy heartbeat's JSON is unchanged) and `install_last_ms` (left out when None); the status does not print them, and its `failures` reading adds `install_failures` like the tick does. The install's pid is `install.pid` (write_private) and its output `install-helper.log` (0600, O_NOFOLLOW), both in the data dir. Over a new `held_by` gate word `install`: no new vocabulary in `next` for a state `detail.install` already names.
