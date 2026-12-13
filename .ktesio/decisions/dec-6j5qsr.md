+++
id = "dec-6j5qsr"
kind = "decision"
title = "A cancelled crawl holds the indexer for 15 minutes"
created = "2026-12-07"
supersedes = ["dec-bxfeb8"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["ux"]
subject = "what-bite-index-cancel-means-daemon"
+++

Islam chose a hold of one crawl interval, counted from the cancel, over the lazy path's 24 hours and over never restarting without a manual rebuild: one `bite index cancel` must stick for a while, but must not look like a dead indexer. Stopping the indexer for good is the login-item intent's `bite daemon uninstall`.
