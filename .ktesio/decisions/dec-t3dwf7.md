+++
id = "dec-t3dwf7"
kind = "decision"
title = "The stand-in crawl worker writes the crawl state as the real worker's writeState does, and holds a crawl until the..."
created = "2026-12-09"
links = ["implements:int-gmrvvh"]
paths = ["crates/bite-bridge/src/bin/bite-fake-helper.rs", "crates/bite-mcp/tests/timeline.rs"]
tags = ["testing", "stand-in"]
+++

...test releases it

Taken without asking on 2026-12-10 in tsk-q3dedr. Every `bite-fake-helper` mode as `bite-crawl` first writes `running` with the pass's mirrors record begun (every mirror `pending`, keeping its `watermark_ms`), and every write carries `mail_completed_at`, `backfill_edge_ms`, `backfill_complete` and `mirrors` from the file unless it moves them (MailCrawler.swift writeState, docs/protocol.md). `done` now ends with failures 0, the watermark at the pass's start, the backfill at the 365-day horizon and every mirror synced (rows 0, watermark_ms the pass start); `fail` carries the keys instead of dropping them. New modes: `partial` (edge 100 days back, backfill_complete false), `live[:s]` and `waiting_mail[:s]` (held until the test drops `fake-crawl-release` in the data dir, which the stand-in takes, or s seconds, 600 by default; then `done`, or `failed` with failures+1), `blocked:<reason>` (reason, probe `mail_automation:-1743`, failures unchanged, exit 0), `crash` (exit 70 after `running`). A test that needs a crawl alive for a while uses the release file, not a sleep. New end-to-end tests that need `indexer.state` start the tick as `bite daemon run --interval-secs 3600` with `XPC_SERVICE_NAME` set to the label under a registered plist, read the status while it sleeps, and stop it (tests/timeline.rs `witnessed`).
