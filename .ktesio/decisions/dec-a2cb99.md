+++
id = "dec-a2cb99"
kind = "decision"
title = "Ingest applies a removal as the surviving occurrence of its key: deleted after the upserts, purge scopes never block it"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-index/src/lib.rs", "crates/bite-index/src/store.rs", "crates/bite-mcp/src/index.rs"]
tags = ["mail", "contract"]
+++

Taken without asking while building tsk-0hm45x, on dec-0zw4ws. `parse_jsonl_text` reads a line with `"removed": true` as a removal (`ParsedBatch.removed` beside `records`); a `removed` that is not a boolean (null included), or a removal without `app`/`id`, is a malformed line, skipped and counted like any other. In `ingest_staged` a removal takes part in the (job_ts, seq) keep-last on (app, account, id) like a record, so a later re-add wins over a removal and a later removal over an upsert; when the survivor is a removal the row is deleted with `EntityIndex::remove_keys` after every upsert of the call is written (keep-last leaves each key one survivor, so no key is both). A removal deletes whatever the purge scopes say (it cannot bring a purged row back), and a re-add that a purge scope drops leaves an earlier removal of its key in the same call in force. A key with no row is a no-op. Any app's removal is honoured: the key is the same for all. `ingest_staged` returns a sixth number, rows deleted, and `ingest_pending` (so the heartbeat's `detail.ingest`) shows `removed` only when above 0, like `skipped_purged`. Deletion vectors mask the row from count, stats and the full-text search at once; nothing waits for the FTS fold. Legacy NULL-account rows are not matched by a removal (account normalized to "").
