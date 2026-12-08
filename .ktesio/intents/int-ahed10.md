+++
id = "int-ahed10"
kind = "intent"
title = "Index advances with no client open and no command run"
created = "2026-12-07"
+++

Why: a crawl starts today only when a Mail search reaches an MCP server or someone runs `bite index rebuild`, and staged batches are ingested only when a server touches the index, so with every client closed the index goes stale until a person rebuilds it by hand. For anyone who leaves bite installed and expects search to find recent mail. `bite daemon run` is a loop of ticks (`--once` runs one): decide from the on-disk crawl state and crawler liveness, start a crawl the way `index rebuild` does, ingest staged batches, fold the full-text index once the crawl settles, and write a heartbeat. This is the thinnest end-to-end path; launchd, permissions and new sources come in later intents.
Out of scope: installing a launchd agent, permission classification, the truthfulness of dead-crawl state in status, new sources.
ac1: with a stand-in `bite-crawl` under a temporary HOME that writes one staged batch and a `done` crawl state, `bite daemon run --once` exits 0, the batch's rows are in the index and `bite index status` reports `pending_batches` 0.
ac2: with no crawler alive and the last completed crawl older than the refresh interval or never completed, one tick starts exactly one crawl; while a crawl is alive (pidfile pid alive and named bite-crawl) a tick starts none.
ac3: the tick decision is a pure function of crawl state, crawler alive, last completed watermark, now and consecutive failures, pinned by a table test with no process, clock or data dir.
ac4: each tick writes a heartbeat in the data dir with the tick time and its action (spawned, ingested, waited, none), and `bite index status` shows it under `indexer`.
ac5: `bite daemon run` stops within 2 s of SIGTERM or SIGINT, also mid-tick, leaving no half-written heartbeat.
