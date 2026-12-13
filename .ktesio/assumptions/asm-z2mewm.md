+++
id = "asm-z2mewm"
kind = "assumption"
title = "Under one process per tick the silent-failure count stops at 1, so the timeline's ladder climbs on the worker's own..."
created = "2026-12-09"
links = ["implements:int-gmrvvh"]
paths = ["crates/bite-mcp/tests/timeline.rs", "crates/bite-mcp/src/daemon.rs"]
tags = ["testing", "resilience"]
confidence = 0.8
leash = 3
+++

...failures

Made without asking on 2026-12-10 in tsk-q3dedr. `daemon::run` marks the crawl start a heartbeat with `silent_failures > 0` names as already counted (the documented safe under-count). Every tick of the timeline is a fresh `--once` process, and each crash tick both inherits the previous start and starts a new crawl, so the start of crash N is always taken as counted by the tick after it: three crashes read `silent_failures` 1, not 3. A long-lived daemon counts each one (its SILENT_COUNTED_FOR stays on the start it counted). The task asked for silent failures to climb to backoff over three crash ticks; the test instead asserts every crash is tried again after one interval and counted at least once, then lets `fail` crawls (the worker's own counter) take the total past the eager bound to `backoff`, held_by backoff with its end ahead, and one success resetting both. No production code changed. A heartbeat field naming the counted start (e.g. `silent_counted_ms`) would let a relaunched daemon count every crash; whether that is wanted is open. Revisit if launchd relaunches between crashing crawls turn out to be common.
