+++
id = "dec-dprsf5"
kind = "decision"
title = "A crawl state that cannot be read never starts a crawl"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience"]
subject = "unreadable-crawl-state"
+++

Taken without asking. No crawl-state file means never run and may start a crawl; a file that cannot be read or parsed, or that names no state, means something is wrong with the data dir and is left alone until a person looks. The lazy path's reader maps both to never_run; the daemon keeps them apart.
