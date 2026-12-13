+++
id = "dec-vn80f8"
kind = "decision"
title = "After five failures the retry interval doubles with each further failure, up to auto_refresh_hours"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "ux"]
subject = "failure-backoff-ladder"
+++

Taken without asking, on the reviewer's finding that five quick failures (Mail closed for an hour) parked the indexer for a day, the lazy path's rule: Mail reopened next morning would have stayed unindexed until evening. From the fifth consecutive failure the interval doubles with each further one, 15 and 30 minutes, 1, 2, 4, 8, 16 hours, capped at `auto_refresh_hours` (a day by default). The time is counted from the later of the daemon's last start and the last failure in the crawl state.
