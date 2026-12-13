+++
id = "dec-xz5t2q"
kind = "decision"
title = "Mail's coverage shows its rows, its watermark and age, the oldest and newest indexed time and the horizon"
created = "2026-12-08"
links = ["implements:int-6e1r07"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-index/src/store.rs"]
tags = ["unattended", "schema", "ux"]
subject = "what-mail-coverage-shows"
+++

Taken without asking on 2026-12-08, while nobody could answer. `coverage.mail` carries `rows`, `watermark_ms` (the crawl state's `mail_completed_at`), `watermark_age_ms`, `newest_ms` and `oldest_ms` (the newest and oldest `updated_ms` among the Mail rows in the store, tracked in the stats scan status already makes, so no second scan) and `horizon_ms` (now less 365 days), beside the `synced` and `reason` every source has. Over rows and the watermark's age only: the intent asks that Mail's coverage shows its newest indexed time against the horizon, and the oldest says whether the index reaches back that far. The completeness rule reads the watermark alone; the two times are for the person reading.
