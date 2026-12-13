+++
id = "dec-2t5z88"
kind = "decision"
title = "last_crawl is printed only when no crawler is alive and a crawl state file exists"
created = "2026-12-08"
links = ["implements:int-6e1r07"]
paths = ["crates/bite-mcp/src/index.rs"]
tags = ["unattended", "schema", "public-api"]
subject = "when-last-crawl-is-printed"
+++

Taken without asking on 2026-12-08, while nobody could answer. `last_crawl` is printed only when no crawler is alive and a crawl state file exists: while a crawl runs, its state is the present and sits under `crawl`, and a never-crawled install has no last crawl. It holds the leftover crawl state's `state`, `job_id`, `window`, `updated_at`, `age_ms`, `failures`, `processed` and `found`, and nothing from it is printed as the current state. A file that exists but cannot be read or parsed is reported with the state `unknown` and its other fields null. Over always printing it, null when there is none: key-stable, but nulls for a thing that does not exist, where the rest of the output already leaves out what does not apply (`hint`, `last_errors`, `purge_scopes`).
