+++
id = "int-02pcn1"
kind = "intent"
title = "A fresh daemon's first crawl is not held back by a failure count an older bite left behind"
created = "2026-12-11"
tags = ["confirmed", "resilience", "found-on-real-mac"]
+++

Why: found on Islam's Mac on 2026-12-11. Upgrading from bite 0.3.0 left `failures: 34` in crawl-state.json (24-hour waits that gave up), so the new indexer read "34 crawls in a row failed", reported `backoff` and would have waited up to 24 hours before its first crawl, for failures it did not cause. For anyone upgrading with an old crawl state.
Out of scope: changing the failure ladder, the worker's own counter (a success still resets it) or what a failure after the first attempt does.
ac1: when no daemon has ever started a crawl on this install (no heartbeat, or one whose `crawl_started_ms` is null), the crawl state's `failures` do not hold the first crawl: `decide` starts it when the spacing gates let it, and a table test pins it with `failures` 34 and with 5.
ac2: `bite index status` agrees: `indexer.state` is not `backoff` and `indexer.next` names the crawl for that case, from the same pure function the daemon uses; after the first start (a heartbeat with `crawl_started_ms`) the failure ladder applies as before, pinned by a test.
ac3: an end-to-end test through the real binary with the stand-in worker: a state of `failures: 34` and no heartbeat starts a crawl on the first tick and a done crawl resets the count; with a heartbeat that already holds a start, the same state is held by `backoff`.
