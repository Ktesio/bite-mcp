+++
id = "dec-x86d4b"
kind = "decision"
title = "An access-granted stamp lifts a block only when it is not ahead of the clock, once per start after it; the lazy path..."
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-5012a0"]
supersedes = ["dec-h5afma"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs"]
tags = ["unattended", "permissions"]
+++

...counts a block's hold from its own last re-probe

Taken without asking on 2026-12-09, in the review-fix round of slc-9zcyjv, restating dec-h5afma with one change. A probe that finds Mail granted stamps `<data-dir>/access-granted` (`{"at_ms"}`, through `fsops::write_private`); `crawl_due_at` treats a `blocked` crawl state as due now when the stamp is at or after the state's `updated_at` (or there is none), is not later than now, and this process has not started a crawl since it (`last_spawn_ms < at_ms`). The change: a stamp ahead of the clock (the clock stepped back since it was written) lifts nothing, where dec-h5afma let one up to an interval ahead lift it; no start could come after such a stamp until the clock reached it, so it lifted the block on every tick, a crawl start each time. `daemon_state` reads `idle`, not `blocked`, while a stamp has lifted the block and `indexer.next` says crawl now (a failed tick still reads blocked). A `blocked` write is its own verdict on the last start (`LastStart::Blocked`): no silent failure and no failure, the silent streak left as it was. The lazy path of a `bite mcp` server with no indexer on duty decides a blocked crawl in `index::lazy_spawn_due` before and apart from its 15-minute per-call cooldown, which a block neither spends nor waits for, counting the hold from `LazyClocks::last_probe_ms`, stamped only when it starts a re-probe.
