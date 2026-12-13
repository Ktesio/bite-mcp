+++
id = "les-13fx7x"
kind = "lesson"
title = "A just-spawned crawl shows the spawner's name; a finished one still answers kill -0"
created = "2026-12-08"
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/daemon.rs"]
tags = ["process", "liveness", "testing"]
+++

What went wrong: the liveness probe in index.rs decided from `ps -o comm=` and `kill -0`, and both lie in the first and the last moment of a crawl. Until a new crawl's exec completes the process still shows the spawner's name (`bite`), so a probe microseconds after a spawn took the crawl for something else, deleted the pidfile it had just written, and left a live crawl nobody could see; under parallel load that was every other spawn. After a crawl exits it is a zombie until its parent collects it: it still answers `kill -0`, and on Linux it still shows its name, so a daemon that keeps running waited on its first finished crawl for good. What to do instead: keep a pidfile written moments ago, or one whose pid is a child of a bite process; read the process state (`ps -o stat=`) and treat `Z` as not live; and for a child the daemon started itself ask the kernel (`waitpid` with `WNOHANG`), which is exact and collects the exit at once. Example: `live_crawler_pid` in index.rs and `crawl_has_exited` in daemon.rs.
