+++
id = "asm-yg75hm"
kind = "assumption"
title = "The row budget caps rows read in full per pass (default 250,000); the sweep always runs to its end"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift"]
tags = ["mail"]
confidence = 0.7
leash = 3
+++

Taken without asking while building tsk-a763qz. `rowBudget` counts rows read in full (row, recipients, body), not sweep rows: the sweep is one cheap SELECT per 1,000-row page, so removals are always computed from the whole horizon. A row over the budget is `deferred`, kept in the snapshot as it was known (or left out when new) so the next pass finds it again; the result is then not `complete`. A missing body is re-read at most `maxBodyRetries` (5) passes, and a retry that still finds nothing stages nothing. 250,000 is a guess at a pass that finishes a fresh index of most Macs in one go.
