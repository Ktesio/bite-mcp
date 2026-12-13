+++
id = "dec-1gx129"
kind = "decision"
title = "The daemon's ticks keep to a wall-clock deadline, so a wake from sleep ticks at once and a clock step starts at most..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-cr94ew"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience", "clock"]
subject = "wall-clock ticks"
+++

...one crawl

Taken without asking on 2026-12-09, while nobody could answer. The loop's sleep counts 100 ms slices, which on macOS stop while the Mac sleeps, so a wake can cost a whole interval. The next tick's deadline is a wall-clock time (`started + interval`), checked in 100 ms slices through one injectable pure step (`sleep_until(now, sleep, stopped)`): the daemon ticks as soon as the wall clock reaches the deadline, or after one interval of slices, whichever comes first, so after a wake the next tick runs at once and after a step back it never waits longer than one interval. A clock step in either direction cannot start two crawls, because a crawl start rests on the spawn lock and the pidfile, not on the clock; the stamps that hold a start (`updated_at`, own start, access-granted) are already sanitised against a clock ahead, and the in-process own-start stamp now is too, so a step back stalls a crawl for no more than one interval. Over `Instant` deadlines: they stop during sleep too.
