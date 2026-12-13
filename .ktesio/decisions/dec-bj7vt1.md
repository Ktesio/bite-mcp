+++
id = "dec-bj7vt1"
kind = "decision"
title = "An unreadable crawl state is moved aside by the daemon after one interval; a crawl state that cannot be read starts..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-wywng4"]
supersedes = ["dec-nyww9k"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience"]
subject = "unreadable crawl state"
+++

...no crawl until then

Supersedes dec-nyww9k, restating dec-wywng4 in its place (2026-12-09, taken unattended). dec-nyww9k held that a crawl state that cannot be read never starts a crawl. That still holds while the file is young: a worker mid-write must never lose its file, and nothing starts a crawl beside what it cannot read. After one crawl interval of the file being unreadable (counted from its mtime and the daemon's first sighting) the daemon renames it to `crawl-state.json.unreadable-<ms>` (kept, the latest three; a link, a directory or an oversize file included), and the next tick sees `never_run`: a full crawl. The heartbeat says `crawl_state_moved_aside`. The goal's end state needs no person to move a file.
