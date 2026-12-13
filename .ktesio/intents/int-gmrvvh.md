+++
id = "int-gmrvvh"
kind = "intent"
title = "Indexing continues through failures until every source is complete"
created = "2026-12-07"
+++

Why: autonomous, always on, resilient, until everything is indexed: crashes, sleep, upgrades, missing pieces and denials must not need a person, and completeness must be reached and then kept. For anyone who installs the indexer and stops thinking about it. This intent closes the gaps between the ones above and defines the end state.
Out of scope: Mail older than the 365-day horizon; other platforms.
ac1: a killed indexer is relaunched by launchd, and its first tick resumes from on-disk state without starting a second crawl beside a live one.
ac2: ticks are scheduled by wall-clock time, so after wake from sleep the next tick runs within one interval; a clock step in either direction never starts two crawls.
ac3: when the crawl worker binary is missing or not the one this bite builds, a tick installs it before spawning (the `install-helper` path), and an impossible install is written to the heartbeat and shown in status.
ac4: when the index store cannot be opened, the indexer moves it aside (kept, not deleted), starts an empty one and crawls from scratch; recorded purge scopes survive and status shows `rebuilt`.
ac5: consecutive crawl failures back off along a table-tested ladder (minutes up to a cap of hours), `indexer.state` reads `backoff` with the end time, one success resets it, and no failure stops the indexer for good.
ac6: backfill windows run one crawl after another up to the 365-day horizon with no `index rebuild --full`, and mirrors are retried on every pass until each is synced.
ac7: once `coverage.complete` is true the indexer keeps delta crawling on the refresh interval and status stays `complete: true` until a source falls behind.
ac8: one end-to-end test with the stand-in worker and a simulated clock walks a 48-hour timeline (stall, denial, crash, wake, recovery) and ends with `coverage.complete` true and never more than one live crawl.
