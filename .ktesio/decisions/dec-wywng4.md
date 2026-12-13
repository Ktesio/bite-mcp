+++
id = "dec-wywng4"
kind = "decision"
title = "An unreadable crawl state is moved aside by the daemon after one interval, so no failure stops the indexer for good"
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-nyww9k"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience"]
subject = "unreadable crawl state"
+++

Taken without asking on 2026-12-09, while nobody could answer. A `crawl-state.json` that cannot be read or parsed made `crawl_due_at` answer `Never` for ever, until a person moved it (dec-nyww9k). The daemon now waits one crawl interval after first seeing it unreadable (counted from the file's mtime and its own first sighting, so a worker mid-write never loses its file: the worker writes through an atomic rename), then renames it to `crawl-state.json.unreadable-<ms>` (kept, the latest three), and the next tick sees `never_run`: a full crawl. The heartbeat's detail says `crawl_state_moved_aside`. A file that is a link, a directory or over the size bound is moved the same way. Over leaving it for the person: the whole point of the goal is that nobody has to.
