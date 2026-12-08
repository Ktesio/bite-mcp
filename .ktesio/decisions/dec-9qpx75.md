+++
id = "dec-9qpx75"
kind = "decision"
title = "The tick heartbeat is indexer-state.json, the last tick only"
created = "2026-12-08"
supersedes = ["dec-vzc99y"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "crates/bite-core/src/fsops.rs"]
tags = ["schema"]
subject = "where-tick-heartbeat-lives-what-holds"
+++

Islam chose one JSON file in the data dir, replaced atomically on every tick, holding only the last tick (time, action, pid, bite version, when a daemon last started a crawl, how many starts ended without a terminal state, and a detail object), over an append-only log and over sharing crawl-state.json with the crawl worker: one writer per file, and status reads one small file. It is written through `fsops::write_private`, the writer behind the other private state files, and the privacy sweep covers it like them. The crawl-start stamp and the silent-failure count are in the file because the crawl state never hears of them; the next daemon reads both back from there, the stamp only while the clock has not left it behind. A heartbeat that cannot be written does not end the daemon.
