+++
id = "dec-pr2064"
kind = "decision"
title = "A window skipped on three crawls in a row is crossed and recorded as a gap, so the Mail backfill can finish"
created = "2026-12-10"
links = ["depends_on:int-gmrvvh", "depends_on:dec-0s3jhm"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["confirmed", "resilience", "mail", "schema"]
subject = "backfill retry cap"
+++

Islam asked for it on 2026-12-10 after 0.6.0 (the limit in asm-703mbm: a mailbox skipped on every crawl held the backfill edge for good). The worker counts consecutive crawls that end a backfill window skipped at the same edge (`backfill_skip_count`, with `backfill_skip_edge_ms`, additive keys in crawl-state.json, preserved like the edge); at the third (one named constant) it crosses the window as if complete, advances the edge, resets the count and appends the window to `backfill_gaps` (a list of `{from_ms, to_ms}`, at most 35, no mailbox or account name). A window crossed with a gap is not indexed for the mailbox that could not be read; the other mailboxes of it were walked. `backfill_complete` can then become true. The status carries `coverage.mail.backfill_gaps` (the count) and, while any exist, a hint that says that many windows of older Mail were crossed because a mailbox could not be read, with `last_errors` naming which. `coverage.complete` stays true with gaps (the goal is a finished index, and the gap is said, not hidden). `bite index rebuild --full` clears the gaps and the count. Over holding the edge for ever: the index would never complete; over silently crossing: the person would never know.
