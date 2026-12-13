+++
id = "dec-ttk9g2"
kind = "decision"
title = "The daemon looks at the store at the top of every tick when index.lance exists, before reading the crawl state; the..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e", "depends_on:dec-bj7vt1"]
paths = ["crates/bite-mcp/src/daemon.rs"]
+++

...tick that moves an unreadable crawl state aside starts nothing

Taken without asking on 2026-12-09 in tsk-03amwm. `tick` calls `index::daemon_store_check` first (a store already open is handed back at no cost, and no store yet is left for the first index call to create), then `clear_crawl_state_after_rebuild`, then reads the crawl state, so the rebuild's clearing is what that tick decides on. Over checking only before an ingest or a fold: the rebuild must clear the watermark before the crawl decision, or the first crawl after it could be a delta. The heartbeat's `detail.rebuilt` is true on the rebuild's tick. For the crawl state, `look_after_unreadable` runs after the read: the tick that renames it to `crawl-state.json.unreadable-<ms>` still reads `unknown` and starts nothing (`detail.crawl_state_moved_aside`), and the next tick reads `never_run`. `unreadable_action` ignores an mtime more than one interval ahead of the clock (a wrong clock, dec-cr94ew) and counts a first sighting ahead of the clock from now. The first sighting is kept in the heartbeat's `unreadable_since_ms` (left out when none) and read back when a daemon starts.
