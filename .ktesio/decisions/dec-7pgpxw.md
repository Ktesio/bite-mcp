+++
id = "dec-7pgpxw"
kind = "decision"
title = "A store rebuild is lock, pending record, rename, open, final record; undone on failure, at most once in six hours,..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e", "depends_on:dec-ttk9g2"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-index/src/store.rs", "docs/protocol.md"]
tags = ["unattended", "resilience", "store"]
+++

...never while a writer holds the lock

Taken on the slc-vxxn2b review (R1, R3, R4), 2026-12-10, refining dec-sp347e. `rebuild_store`: (1) `bite_index::lock_store_writer(index.lance)` (the same `.writer.lock` every writer takes, which moves with the folder), without waiting; Busy is `StoreCheck::Busy` and the heartbeat says `detail.store_busy: true`, nothing touched; the lock is held until the rename is done. (2) `index-rebuilt.json` written with `pending: true` and `previous` (the record it replaces, or null), the kept name chosen up front. (3) rename to `index.lance.corrupt-<ms>`; a failure puts the previous record back (or removes it). (4) open the empty store; a failure removes an empty folder the open made and renames the store back with the record put back, or, when the new folder holds files, keeps the rebuild as done (record final) and says so in the error. (5) the record without `pending`/`previous`. A pending record (daemon killed half way) is settled at the top of `daemon_store_check`: kept name on disk, the mark goes; otherwise the previous record comes back. Pending records are ignored by the status and by `clear_crawl_state_after_rebuild`. A Corrupt failure is looked at again after one second (a store another process is creating reads as a table with no versions) before acting. At most one rebuild per `REBUILD_EVERY_MS` (6 h) by the record's `at_ms`, a stamp ahead of the clock counting as now: `StoreCheck::RebuiltRecently`, heartbeat `detail.rebuild_skipped: "recent"`, store left.
