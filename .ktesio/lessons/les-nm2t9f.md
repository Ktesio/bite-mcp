+++
id = "les-nm2t9f"
kind = "lesson"
title = "A check-then-create across processes needs an already-exists arm, and a race is proven by a test that fails every..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-index/src/store.rs"]
tags = ["concurrency", "testing"]
+++

...time before the fix

What went wrong: the store opened with "is the table there? if not, create it", which is fine for one process; the resident indexer made two processes reach a fresh data dir together, its first tick beside a first status call, and the loser got `Table 'entities' already exists`. It showed only on CI: the daemon test had passed a hundred times locally, because the status call's timing decided whether it raced. What to do instead: wherever two bite processes can be first to create something, the loser's "already exists" reads as success, and any other refusal is reported; and a race gets a test that fails every time before the fix, so that the pass after it means something: here eight threads behind a barrier open one fresh store, 15 of 15 runs failed before and 0 of 25 after. Example: `ensure_table` and `opening_a_fresh_store_from_many_places_at_once_all_succeed` in crates/bite-index/src/store.rs.
