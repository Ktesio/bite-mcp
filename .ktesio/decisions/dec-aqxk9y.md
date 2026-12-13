+++
id = "dec-aqxk9y"
kind = "decision"
title = "The backfill retry cap's keys are absent when empty: no backfill_skip_count/backfill_skip_edge_ms while no count..."
created = "2026-12-10"
links = ["depends_on:dec-pr2064", "implements:int-qb8863"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["schema", "mail"]
subject = "backfill retry cap keys"
+++

...runs, no backfill_gaps while none was crossed

Taken in tsk-46yqxf (Swift worker). The worker writes `backfill_skip_count` (integer above 0) and `backfill_skip_edge_ms` (non-negative integer) together, only while a count runs, and drops both when a clean window moves the edge or the third skip crosses it; `backfill_gaps` (array of `{from_ms, to_ms}`, newest last, at most 35) is written only while non-empty. A reader (the Rust status, ac2's `coverage.mail.backfill_gaps`) must read an absent key as 0 / an empty list. The Swift reader drops a count without a readable edge, and any gap whose bounds are not non-negative integers with from <= to. In Swift the state is `MailCrawler.BackfillSkips` beside (not inside) `BackfillCursor`, so cursor equality is unchanged; `writeState(..., skips:)` keeps the file's keys on every write that does not cover all Mail (bulk, `--mailbox`) or does not pass them.
