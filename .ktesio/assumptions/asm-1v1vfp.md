+++
id = "asm-1v1vfp"
kind = "assumption"
title = "complete is held across a live pass without reading a start stamp, and a pending mirror is dated by its watermark_ms..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-5av4k8", "depends_on:dec-agt5y6"]
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["unattended", "resilience", "status"]
confidence = 0.7
leash = 3
+++

...alone

Calls made building dec-5av4k8 in tsk-eh1yrw without asking. (1) "A crawler alive that was started after the last completed pass" is not checked against the heartbeat's `crawl_started_ms`: a crawl alive within the hour of a complete pass is either the next pass or the one that stamped the watermark finishing its mirrors, and Mail is caught up to the watermark either way; a crawl a server or `index rebuild` started leaves no stamp in the heartbeat, so reading one would drop `complete` for it. The hold is `alive && backfill complete && mail_completed_at under COMPLETE_HOLD_MS (4 x 15 min) old, and not more than one interval ahead`. (2) During a held pass a mirror reading `pending` counts as synced when its entry's `watermark_ms` (start of the last pass in which it synced, carried across `pending` by dec-agt5y6) is under an hour old; `at_ms` of a pending entry is this pass's start and dates nothing earlier. Known limit: the worker's `begin` overwrites the last finished entry, so a mirror that failed in the last finished pass but synced in an earlier pass within the hour reads as counted for the length of the next live pass; its own outcome shows again when that pass writes its entry. A per-entry `last_outcome` from the worker would close it. (3) Only `complete` is held: Mail's `synced`/`reason` (`crawling`) and each mirror's (`pending`) still say the present.
