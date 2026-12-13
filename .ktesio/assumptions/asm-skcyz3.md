+++
id = "asm-skcyz3"
kind = "assumption"
title = "A rebuild keeps mail_source and mail_source_reason in the crawl state"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-mcp/src/index.rs"]
tags = ["mail"]
confidence = 0.75
leash = 2
+++

Taken without asking while building tsk-0hm45x. `CLEARED_BY_REBUILD` stays `mail_completed_at`, `backfill_edge_ms`, `backfill_complete`, `mirrors`: the two source keys say how the last pass read Mail, not what the store holds, and with no watermark the worker's disk pass deletes its snapshot and re-stages every live row anyway (dec-nnrtcj). So `coverage.mail.source` keeps naming the last pass's reader between a rebuild and the next pass. If they should read null after a rebuild, add both keys to the list.
