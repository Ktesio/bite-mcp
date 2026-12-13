+++
id = "dec-vzc99y"
kind = "decision"
title = "The tick heartbeat is indexer-state.json, the last tick only"
created = "2026-12-07"
supersedes = ["dec-d67jsa"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "crates/bite-core/src/fsops.rs"]
tags = ["schema"]
subject = "where-tick-heartbeat-lives-what-holds"
+++

Islam chose one JSON file in the data dir, replaced atomically on every tick, holding only the last tick (time, action, pid, bite version, when a daemon last started a crawl, and a detail object), over an append-only log and over sharing crawl-state.json with the crawl worker: one writer per file, and status reads one small file. It is written through `fsops::write_private`, the writer behind the other private state files, and the privacy sweep covers it like them. The crawl-start stamp is in the file because a worker that dies before writing any state leaves no other trace of the attempt; the next daemon reads it back from there, unless the clock has left that stamp behind.
