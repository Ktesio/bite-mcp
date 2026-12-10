+++
id = "asm-7es4wt"
kind = "assumption"
title = "Rust reading of index_exclude and the gap hint: config order on the flag, a fresh read at spawn and status, the gap..."
created = "2026-12-10"
links = ["implements:int-qb8863", "depends_on:dec-ksw310", "depends_on:dec-pr2064", "depends_on:dec-aqxk9y"]
paths = ["crates/bite-core/src/config.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-bridge/src/bin/bite-fake-helper.rs", "docs/protocol.md", "docs/configuration.md"]
confidence = 0.75
leash = 3
+++

...hint after backfill_pending, the cap count only in that hint

Calls made in tsk-aw3a4g without asking. (1) `--skip-mirrors` carries the sources in the order the config lists them (`bite config set index-exclude notes,messages` -> `--skip-mirrors notes,messages`), not a canonical order; `parse_exclusion` trims, lower-cases and dedupes in the given order, and `Config::excluded_sources` drops from a hand-edited file any word that is not calendar/reminders/contacts/notes/messages (mail included), so neither the flag nor the status ever sees one. (2) `spawn_crawl` and `index::status` read the config with `Config::load()` at every call (the daemon fills `Config::cached` at its first tick through `backoff_cap_ms`); a tripwire pins `spawn_crawl` to `Config::load()` and the status assembly to no `Config::`. (3) A mirror entry that reads `excluded` while the config does not exclude the source reads `never_crawled` with no crawl alive and `pending` with one; it never counts as synced in a held pass (its watermark is null). (4) The gap hint sits right after the `backfill_pending` hint and before the staged/quarantined batches: dec-93bwbg already puts the rebuilt note BEFORE backfill_pending, so "after the backfill-pending family, before the rebuilt note" could not both hold; backfill_pending and rebuilt orders are unchanged. (5) The retry cap's count (`Seen.backfill_skip`) is not a status key; while it runs at the current edge and is below 3 it adds one clause to the backfill_pending hint ("...ended with a mailbox skipped on N crawl(s) in a row, and at 3 it is crossed and recorded as a gap"); `BACKFILL_SKIP_CAP` = 3 in daemon.rs mirrors Swift's skipCap. (6) The Notes/Messages hints' `bite config set index-exclude` command lists the sources already excluded first, then the ones the hint is about, so running it keeps the existing setting; the clause is added for whichever excludable source the FDA or app_not_running hint names. (7) The stand-in worker (bite-fake-helper) logs its argv to `fake-crawl-args` and honours `--skip-mirrors` with the worker's excluded entry.
