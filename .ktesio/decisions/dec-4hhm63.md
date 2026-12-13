+++
id = "dec-4hhm63"
kind = "decision"
title = "indexer in bite index status also reports whether the daemon pid is alive"
created = "2026-12-08"
supersedes = ["dec-eb2ypy"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["public-api", "schema"]
subject = "indexer-status-fields"
+++

Islam chose to also probe alive now, over heartbeat fields only. `indexer` in `bite index status` holds last_tick_ms, age_ms, action, pid, version, crawl_started_ms, silent_failures, detail and `alive`, which is true when the heartbeat's pid is a live `bite daemon run`: read through ps from absolute paths, the executable's name and the adjacent arguments `daemon run` both required, cached for five seconds like the crawl probe, and reported alive when no probe could run. The key appears only when a heartbeat exists, so healthy output stays key-stable. The daemon's fuller state (installed, idle, blocked, backoff) stays with the status intent.
