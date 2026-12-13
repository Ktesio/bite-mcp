+++
id = "dec-cr94ew"
kind = "decision"
title = "A watermark or a crawl-state stamp more than one interval ahead counts as nothing recorded; nearer stamps ahead of..."
created = "2026-12-08"
supersedes = ["dec-8ygwrz"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience"]
subject = "clock-ahead-stamps"
+++

...now keep holding

Taken without asking, on reviewer findings, and refined by the slice review. The crawl worker preserves the watermark on every write, so one stamped by a wrong clock would park the indexer until that date: a watermark further than one interval ahead of now is read as missing. Holds and spacings are the other way round for a clock that merely stepped back: a cancel or a spacing stamped ahead of now keeps holding until the clock passes it. But a crawl-state stamp further ahead than the longest failure backoff was written by a clock that was wrong, and holding until the clock reached it could be forever: it counts as nothing recorded too.
