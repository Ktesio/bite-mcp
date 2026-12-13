+++
id = "asm-4h2gyj"
kind = "assumption"
title = "The retry cap counts only the backfill window at the edge, clears on any window that moves the edge, and a..."
created = "2026-12-10"
links = ["depends_on:dec-pr2064", "implements:int-qb8863"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift"]
tags = ["mail", "resilience"]
subject = "backfill retry cap scope"
confidence = 0.75
leash = 2
+++

...no-watermark restart clears it like --full

Calls made in tsk-46yqxf without asking. (1) A skip counts only for a "backfill" window whose toMs reaches the edge and whose fromMs lies below it (the one that would move the edge), at most once per crawl per edge (`BackfillProgress.countedEdgeMs`); windows below an uncrossed edge count nothing. (2) The count is cleared by any window that moves the edge, the catch-up included when it does (a first crawl's lead), not only a backfill window. (3) `backfillSkipsStart` clears count and gaps whenever the cursor starts over: `--full` and also no usable watermark (index wiped or rebuilt), since every window, a crossed one included, is walked again. (4) After a crossing the windows below it in the same crawl may move the edge further and may start a new count at the new edge in that same crawl.
