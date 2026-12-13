+++
id = "dec-sp347e"
kind = "decision"
title = "An index store that cannot be opened is moved aside, kept, and rebuilt empty; purge scopes survive and status says..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-9qpx75"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-index/src/store.rs", "crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience", "store"]
subject = "index store rebuild"
+++

...rebuilt

Taken without asking on 2026-12-09, while nobody could answer. When opening the store (`index.lance`) fails with an error that is corruption (not a permission, a lock, a full disk or a missing parent: those are classified by `ErrorKind` and left alone, since moving the store would not fix them), the indexer renames it to `index.lance.corrupt-<ms>` in the same private folder (kept, never deleted; the three newest are kept and older ones listed in the status for a person to remove), opens an empty one, clears only `mail_completed_at` and the `mirrors` record in `crawl-state.json` (so the next crawl is a full one) and writes `index-rebuilt.json` `{at_ms, kept_as}` (a file name, not a path). `purge-scopes.json` is not touched: it lives beside the store, which is why a rebuilt index still keeps forgotten scopes out. `bite index status` gains `rebuilt` (`{at_ms, age_ms, kept}`) for 30 days after a rebuild, and a hint line while it is there. The daemon does this on its tick; a `bite mcp` server does not (it reports `index_unavailable` as now). Over deleting it: a wrong guess must not lose the user's index.
