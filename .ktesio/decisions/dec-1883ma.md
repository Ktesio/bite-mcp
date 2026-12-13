+++
id = "dec-1883ma"
kind = "decision"
title = "The indexer's next action is an object: crawl, watch or wait, with at_ms, in_ms and the gate that holds a crawl"
created = "2026-12-08"
links = ["implements:int-6e1r07"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs"]
tags = ["unattended", "schema", "public-api"]
subject = "shape-of-the-indexers-next-action"
+++

Taken without asking on 2026-12-08, while nobody could answer. `indexer.next` is one object: `action` is `crawl` (the daemon starts a crawl at `at_ms`, with `in_ms` until then), `watch` (a crawl is alive and the daemon ingests what it stages) or `wait` (nothing is scheduled until something changes, which the hint names); `held_by` says which gate sets a crawl's time, `spacing` (the crawl state's last word is younger than one interval), `own_start` (the daemon started a crawl inside the interval), `backoff` (a failing crawl is left alone) or `watermark` (the last completed crawl is younger than the interval), and is null when the crawl is due now. The time is the latest of the gates that hold, so it is the earliest moment a tick would start a crawl. Over one sentence: a reader compares times without parsing it; over `at_ms` alone: what happens at that time is left to guess.
