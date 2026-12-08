+++
id = "dec-d67jsa"
kind = "decision"
title = "The tick heartbeat is indexer-state.json, the last tick only"
created = "2026-12-07"
supersedes = ["dec-gxxxsb"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs"]
tags = ["schema"]
subject = "where-tick-heartbeat-lives-what-holds"
+++

Islam chose one JSON file in the data dir (0600, replaced atomically on every tick) holding only the last tick (time, action, pid, bite version, when a daemon last started a crawl, and a detail object), over an append-only log and over sharing crawl-state.json with the crawl worker: one writer per file, and status reads one small file. The crawl-start stamp is in the file because a worker that dies before writing any state leaves no other trace of the attempt; the next daemon reads it back from there.
