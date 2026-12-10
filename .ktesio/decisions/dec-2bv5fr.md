+++
id = "dec-2bv5fr"
kind = "decision"
title = "A tick installs the crawl worker before spawning when it is missing or was installed by another bite, in a child it..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-9qpx75"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/helper.rs", "crates/bite-mcp/src/index.rs"]
tags = ["unattended", "resilience", "install"]
subject = "worker install at spawn"
+++

...watches

Taken without asking on 2026-12-09, while nobody could answer. The worker the daemon starts must be the one this bite builds. `bin/bite-crawl.stamp` (a small JSON file written by `install-helper` beside the worker, through `fsops::write_private`) holds the version of the bite that installed it. A tick that is about to spawn a crawl and finds the worker missing, or the stamp absent or not this bite's version, runs `bite install-helper --force` as a child of its own (the current executable, fixed arguments, output to a private log in the data dir), without waiting for it: a Swift build takes minutes and must not stop the heartbeat. While that child is alive the tick starts no crawl and says `installing` in the heartbeat; when it exits the next tick spawns. A failed install (exit not zero, or no worker after it) is written to the heartbeat (`detail.install`: a short word, no path) and counts as a failure on the failure ladder (`install_failures` in the heartbeat feeds the ticks' failure count, so the backoff ladder spaces the retries, 15 minutes doubling to the cap) and shows in `bite index status` as `blocked` with a hint that names `bite install-helper`. One success resets it. Over installing inline in the tick: it would hold the daemon for the whole build.
