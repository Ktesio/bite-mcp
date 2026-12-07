+++
id = "dec-8ygwrz"
kind = "decision"
title = "A watermark more than an interval ahead counts as nothing recorded, while holds keep holding on a stamp that is ahead"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience"]
subject = "clock-ahead-stamps"
+++

Taken without asking, on two reviewer findings. The crawl worker preserves the watermark on every write, so one stamped by a wrong clock would park the indexer until that date: further than one interval ahead it is read as missing. Holds and spacings are the other way round: a cancel stamped ahead of now is not voided by the clock stepping back, and keeps holding until the clock passes it.
