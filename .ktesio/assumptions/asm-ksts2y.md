+++
id = "asm-ksts2y"
kind = "assumption"
title = "An own-start stamp a little ahead of the clock is read as now and stored back, and the status reads the heartbeat's..."
created = "2026-12-09"
links = ["touches:int-gmrvvh", "depends_on:dec-1gx129"]
paths = ["crates/bite-mcp/src/daemon.rs"]
confidence = 0.75
leash = 2
+++

...stamp the same way

Made without asking on 2026-12-09, in tsk-gbs9j6 (int-gmrvvh#ac2), to make dec-1gx129's "a step back stalls a crawl for no more than one interval" hold for the in-process stamp. `own_start_on_clock(stamp, now)`: further than one interval ahead of now it is nothing recorded (as before for the inherited stamp); at most one interval ahead it reads as `now`, so it holds one interval from the tick that sees it rather than until the clock catches up and an interval after; at or behind now it is unchanged. Each tick settles `LAST_SPAWN_MS` with it before anything reads it (`settle_own_start`) and stores the result back, so a pre-step stamp no longer outweighs the next start in `remember_start`'s `fetch_max`, and `SILENT_COUNTED_FOR` follows the stamp it pointed at (a counted silent start is not counted again under its new stamp). `trusted_crawl_started`, which the daemon's start and `bite index status`'s `indexer.next` use, now applies the same rule, so a heartbeat stamp up to one interval ahead reads as now there too (it used to be kept as written).

Left as it was: a terminal write that the worker stamps between a step back and the next tick can still predate the settled stamp and be read as a silent ending; that was so before (it predated the unsettled stamp too). Revisit if silent failures are seen to climb after clock steps.
