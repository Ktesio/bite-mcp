+++
id = "dec-gd417f"
kind = "decision"
title = "blocked means the daemon cannot get a crawl through until a person acts: an unreadable crawl state, a blocked crawl..."
created = "2026-12-08"
links = ["implements:int-6e1r07"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs"]
tags = ["unattended", "schema", "status"]
subject = "what-blocked-means-until-permissions-part"
+++

...state, a dead crawl left waiting for Mail, or a tick that failed

Taken without asking on 2026-12-08, while nobody could answer. `indexer.state` reads `blocked` when the daemon cannot get a crawl through until a person acts. Four cases, each with its own hint: the crawl state cannot be read as JSON (the daemon's `unknown`, which never starts a crawl); the crawl state's state is `blocked`, which the permissions part will write; no crawler is alive and the crawl state was left `waiting_mail`, so the next crawl waits again until a person opens Mail or approves its automation prompt (the daemon still starts that crawl when its spacing allows, which `next` reports); and the last tick could not do what it decided, whose error the heartbeat holds and the hint repeats. Over counting only what the daemon refuses by itself: a dead crawl waiting for Mail would read `idle`, although nothing moves until a person acts. A crawler that is alive and waiting is a wait, not a block: `crawl.state` says `waiting_mail` and the indexer reads `running`.
