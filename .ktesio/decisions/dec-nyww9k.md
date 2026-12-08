+++
id = "dec-nyww9k"
kind = "decision"
title = "A crawl state that cannot be read never starts a crawl"
created = "2026-12-08"
supersedes = ["dec-dprsf5"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience"]
subject = "unreadable-crawl-state"
+++

Taken without asking. No crawl-state file means never run and may start a crawl; a file that cannot be read or parsed, or that names no state, means something is wrong with the data dir and is left alone until a person looks. The lazy path's reader maps a read error to never_run and a parse failure to a state it then spawns a crawl for; the daemon keeps the three apart.
