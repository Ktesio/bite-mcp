+++
id = "asm-jtnq5g"
kind = "assumption"
title = "A first try leaves out only the crawl state's failures; silent endings and failed installs still count, and the tick..."
created = "2026-12-11"
links = ["implements:int-02pcn1"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs"]
tags = ["resilience", "unattended"]
confidence = 0.8
leash = 3
+++

...also needs no start in its own memory

Made without asking in tsk-pkbqp8 (int-02pcn1). `daemon::failures_for_gating(seen, own, first_try)` drops only the crawl state's `failures` on a first try; `own` (the heartbeat's silent endings plus failed installs of the worker) still counts, since only a daemon on this install can have climbed it. `daemon::first_try(beat)` is no heartbeat, an unreadable one (read_heartbeat gives None) or one with `crawl_started_ms` null. The tick additionally requires `last_spawn_ms()` to be None, so a daemon whose heartbeat write failed after its first start does not keep treating every try as the first; `bite index status` cannot see that memory and reads the heartbeat alone, so the two differ only while heartbeat writes fail. A heartbeat whose stamp is far ahead (a wrong clock, dropped by `trusted_crawl_started`) still counts as a recorded start: the ladder applies. blocked and cancelled keep their own rules; waiting_mail stays `blocked` in the status either way.
