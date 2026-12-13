+++
id = "dec-93bwbg"
kind = "decision"
title = "The rebuilt hint comes after every actionable hint and shows only until coverage.complete is true again; the..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e"]
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["status"]
+++

...backfill_pending hint points at last_errors and bite doctor

Taken on the slc-vxxn2b review (R7, R10), 2026-12-10. In `status_hint` the rebuild line sits after the blocked-indexer hint and before `backfill_pending`, staged and quarantined batches, and is shown while `rebuilt` is shown (30 days, not ahead of the clock) and `coverage.complete` is not true; the 7-day `REBUILT_HINT_MS` is gone. A denied permission after a rebuild shows the permission hint; a complete index after a rebuild has no hint. The `backfill_pending` hint no longer names `bite index rebuild --full` (it resets the edge and does not help a mailbox skipped every time): the index is catching up on older Mail by itself; if `coverage.mail.backfill_edge_ms` has not moved for a day a mailbox may be skipped every time, `last_errors` in `bite index status` says which and `bite doctor` is the next step.
