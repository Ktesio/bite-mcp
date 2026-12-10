+++
id = "dec-hqesxg"
kind = "decision"
title = "coverage.mail.backfill_gaps is always one integer, and the config's index_exclude, not the last pass, decides..."
created = "2026-12-10"
links = ["implements:int-qb8863", "depends_on:dec-ksw310", "depends_on:dec-pr2064"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-core/src/config.rs", "docs/protocol.md"]
tags = ["status", "schema", "config"]
+++

...whether a source reads excluded

Taken in tsk-aw3a4g to build dec-ksw310 and dec-pr2064 on the Rust side; readers and the docs skeleton follow it. `coverage.mail.backfill_gaps` is always present: the count of well-formed `{from_ms, to_ms}` spans in the crawl state's `backfill_gaps` (non-negative integers, from <= to, the newest 35), 0 when the key is absent or not an array; gaps never make Mail unsynced or `coverage.complete` false. A source named by the config's `index_exclude` (read fresh per status call, through `StatusParts.excluded`, so `status_json` stays pure) reads `{rows, synced: false, reason: "excluded"}` whatever its mirror entry says, and is skipped in `coverage.complete`; an entry that reads `excluded` for a source the config does not exclude reads as no entry. `excluded` sources never produce a hint. `index_exclude` reaches the worker only through `spawn_crawl` (the one place that builds its arguments), read with `Config::load()` at each spawn.
