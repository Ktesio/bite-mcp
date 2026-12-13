+++
id = "asm-chvd0z"
kind = "assumption"
title = "After a rebuild the crawl state is cleared only on a tick with no crawl alive, under the spawn lock, tracked by..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/daemon.rs", "docs/protocol.md"]
confidence = 0.75
leash = 3
+++

...crawl_state_cleared in index-rebuilt.json

Made without asking on 2026-12-09 in tsk-03amwm. The crawl worker writes back the watermark it read when it started on every write, so clearing `mail_completed_at`, `backfill_edge_ms`, `backfill_complete` and `mirrors` while a crawl is alive would be undone and the next crawl would be a delta into an empty store. `index-rebuilt.json` therefore carries a third key, `crawl_state_cleared` (false when written), and `clear_crawl_state_after_rebuild` runs every tick: with no crawl alive and the `.spawn.lock` held it removes those keys (every other key kept, `write_private`), then sets it true. An unreadable crawl state is left (it is moved aside on its own, and then the next crawl is full anyway). The store itself is moved and the empty one opened at once, so ingest goes on while a crawl runs.
