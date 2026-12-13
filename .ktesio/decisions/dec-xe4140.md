+++
id = "dec-xe4140"
kind = "decision"
title = "index status reports the present: idle when nothing crawls, leftovers under last_crawl, coverage and the indexer beside"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["public-api", "schema"]
subject = "index-status-shape"
+++

A dead crawl's state was printed as current, which is what made the index look stuck. From now on `crawl.state` describes a live crawl and reads `idle` when none is alive; the previous crawl's state moves under `last_crawl` with its age; `coverage`, `indexer` and a `hint` that names the next command sit beside it. Agents and the docs read this shape, so it changes once, here, and old keys are not reused with different meanings.
