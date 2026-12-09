+++
id = "dec-h5afma"
kind = "decision"
title = "A probe that finds access granted stamps access-granted; a stamp after the block lifts it once"
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-5012a0"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["unattended", "permissions"]
subject = "access-granted stamp"
+++

Taken without asking on 2026-12-09, while nobody could answer. A probe that finds access granted (`bite daemon probe`, the next task) calls `daemon::record_access_granted()`, which writes `<data-dir>/access-granted` as `{"at_ms": <epoch ms>}` through `fsops::write_private` (0600, atomic), best effort. Readers use `daemon::read_access_granted`, a plain file of at most 1 MiB through `read_state_file`, never a link. `crawl_due_at` treats a `blocked` crawl state as due now when the stamp is at or after the state's `updated_at` (or there is none), the stamp is no more than one crawl interval ahead of now (a wrong clock counts as nothing), and this process has not started a crawl since the stamp (`last_spawn_ms < at_ms`). The last condition spends the stamp: a crawl started after the grant that dies before writing waits out the block's hold like any other instead of being started on every tick. Over deleting the file after use: the daemon, the status and every lazy server read it, and no one of them owns it; a stamp that compares with the block's last word needs no cleanup.
