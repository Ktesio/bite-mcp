+++
id = "asm-e71cqp"
kind = "assumption"
title = "Opening the store loads its table's manifest and a storage-library panic there is IndexError::Corrupt; only open..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e"]
paths = ["crates/bite-index/src/store.rs", "crates/bite-mcp/src/index.rs"]
confidence = 0.7
leash = 3
+++

...failures trigger a rebuild

Made without asking on 2026-12-09 in tsk-03amwm (int-gmrvvh#ac4). `EntityIndex::open` used to list table names only, so a store with broken manifests "opened" and failed at the first query; and lance 14 panics (subtract overflow in `load_manifest`) on a manifest that is not one, in debug and release alike. `open` now loads the table's latest manifest once (`load_table`), catching a panic as `IndexError::Corrupt(<panic text>)` and looking once more after a `TableNotFound` (an `index wipe` drops and recreates the table beside an open). This changes every caller: `bite mcp` now reports `index_unavailable` at open for such a store instead of at the first query. A data file cut short (a fragment) still opens and fails only on scans and ingests: that is not "cannot be opened", and nothing rebuilds it. Revisit if ingest or stats errors on data files are seen to leave the indexer stuck.
