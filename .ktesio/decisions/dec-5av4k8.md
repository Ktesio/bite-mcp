+++
id = "dec-5av4k8"
kind = "decision"
title = "A complete index stays complete while its next delta crawl runs, and falls behind only when a pass has been missed"
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-d5nwnj"]
paths = ["crates/bite-mcp/src/index.rs"]
tags = ["unattended", "resilience", "status"]
subject = "complete stays complete"
+++

Taken without asking on 2026-12-09, while nobody could answer. `coverage.complete` is true only while the Mail watermark is under 15 minutes old, so it turned false the moment a delta was due and stayed false for the whole of that crawl, with every mirror `pending`. It now stays true across a delta pass: the Mail watermark counts as current for up to four intervals (one hour) when a crawler is alive that the daemon or a server started after the last completed pass, and a mirror that reads `pending` during such a live pass counts as the state it had (its previous `synced`, as its entry's `watermark_ms` dates it within the same hour). Past that hour with no completed pass, or with a mirror not synced in its last finished pass, it is `false` and the hint names why. `reason` still says `crawling` for Mail during a live pass; only `complete` is latched. Over a latch stored on disk: a status read must stay a function of what is on disk now.
