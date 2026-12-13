+++
id = "asm-4j1bh5"
kind = "assumption"
title = "A second install waits 20 minutes for the install lock, and a corrupt-looking store is looked at again after 1..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-7mew68", "depends_on:dec-7pgpxw"]
paths = ["crates/bite-mcp/src/helper.rs", "crates/bite-mcp/src/index.rs"]
confidence = 0.7
leash = 3
+++

...second before a rebuild

Made without asking on 2026-12-10 in the slc-vxxn2b review fixes. 20 minutes (`INSTALL_LOCK_WAIT`) covers a cold Swift build of the helper and worker on a slow Mac; a daemon's install child that waits longer fails, counts on the install failure ladder and is retried. 1 second (`STORE_SECOND_LOOK`) covers another process creating the store (its table listed before its first manifest is written), which read as a table with no versions and was moved aside: seen as a flaky `a_long_crawl_is_ingested_and_folded_by_a_later_tick` (status got "Table 'entities' was not found"). Revisit if installs are seen timing out on the lock, or if a store mid-creation is still moved aside.
