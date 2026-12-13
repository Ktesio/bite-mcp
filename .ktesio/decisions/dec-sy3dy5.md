+++
id = "dec-sy3dy5"
kind = "decision"
title = "A tick waits up to 10 s for a crawl it started"
created = "2026-12-07"
supersedes = ["dec-kyg1v8"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["ux"]
subject = "whether-tick-waits-crawl-started"
+++

Islam chose a bounded wait over returning at once: a short delta crawl is spawned, ingested and folded by one tick, so `bite daemon run --once` is end to end, and a stop signal arriving mid-tick is seen within one 250 ms step. A longer crawl is left running detached and ingested by later ticks.
