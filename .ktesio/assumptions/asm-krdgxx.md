+++
id = "asm-krdgxx"
kind = "assumption"
title = "The lazy path keeps its 15-minute per-process cooldown in front of the blocked probe, and omits invalid block tokens..."
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["permissions", "status"]
confidence = 0.7
leash = 2
+++

...rather than printing null

Made without asking on 2026-12-09. (1) `auto_refresh_if_stale` still checks its per-process 15-minute cooldown first, then, for a `blocked` state, asks `daemon::decide` through `blocked_probe_due` (the same `crawl_due_at`, with the access-granted stamp). So a server with no indexer on duty never probes inside a block's hold, but probes a `mail_not_running` block at most every 15 minutes rather than every 2: the lazy path is the fallback, and moving the cooldown would add a crawl-state read to every search call. (2) `last_crawl.reason`/`probe` are left out, not null, when the file's values are not tokens, as the task said; no other state carries the keys, so the docs skeleton (a `failed` sample) is unchanged and the keys are documented in prose. (3) A blocked state with no token reason gives `coverage.mail.reason` `unknown`, as a mirror's non-token reason does.
