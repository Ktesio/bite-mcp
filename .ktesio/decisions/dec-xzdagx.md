+++
id = "dec-xzdagx"
kind = "decision"
title = "The backfill-gaps hint is the last in dec-0z2t2q's order and points at a rebuild, not at last_errors"
created = "2026-12-10"
links = ["implements:int-qb8863", "depends_on:dec-pr2064", "depends_on:dec-0z2t2q"]
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["status", "ux"]
subject = "backfill gaps hint"
+++

Review fix F2 of slc-t0kfhy. The gaps hint returned before the staged/quarantined-batches hints, masking them while any gap existed, and claimed `last_errors` says which mailbox although the crawls after a crossing may be clean. It now comes after the quarantined batches, last of all, and reads "N window(s) of older Mail were/was crossed because a mailbox could not be read while they were/it was crawled: that mail is not indexed; `bite index rebuild --full` tries them/it again", no path, mailbox or account. `coverage.complete` stays true with gaps (unchanged, documented in mail_coverage and docs/protocol.md).
