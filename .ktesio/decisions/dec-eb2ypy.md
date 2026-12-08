+++
id = "dec-eb2ypy"
kind = "decision"
title = "indexer in bite index status also reports whether the daemon pid is alive"
created = "2026-12-07"
supersedes = ["dec-4fh6sf"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["public-api", "schema"]
subject = "indexer-status-fields"
+++

Islam chose to also probe alive now, over heartbeat fields only. `indexer` in `bite index status` holds last_tick_ms, age_ms, action, pid, version, crawl_started_ms, detail and `alive`, which is true when the heartbeat's pid is alive and its command line (read through ps from absolute paths, never PATH) names `daemon` and `run`; when no ps could run it fails safe and reports alive. The key appears only when a heartbeat exists, so healthy output stays key-stable. The daemon's fuller state (installed, idle, blocked, backoff) stays with the status intent.
