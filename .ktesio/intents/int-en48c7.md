+++
id = "int-en48c7"
kind = "intent"
title = "The indexer's last two limits are lifted: a skipped mailbox cannot hold the backfill for ever, and a source can be..."
created = "2026-12-10"
links = ["depends_on:int-41hzr6"]
tags = ["confirmed", "release", "resilience"]
+++

...left out of complete

Why: v0.6.0 shipped with two documented limits (asm-703mbm: a mailbox skipped on every crawl keeps the Mail backfill from finishing; dec-d5nwnj: a person who never opens Notes can never reach coverage.complete). Islam asked for both on 2026-12-10, to ship as 0.6.1, with the release notes' missing pull requests listed and bite --help re-captured on the sites after it. For anyone whose Mail has a mailbox Mail cannot read, or who does not use Notes or Messages.
Out of scope: excluding Mail; deleting rows of an excluded source; the site captures (a separate task in other repositories).
ac1: a Mail window skipped on three crawls in a row at the same edge is crossed: the edge advances, `backfill_gaps` lists the window (from and to, no names), `backfill_complete` can become true, and a Swift test over the window bookkeeping pins the count, the crossing, the reset after a clean window and the clearing by --full.
ac2: `bite index status` reports `coverage.mail.backfill_gaps` and, while any exist, a hint naming how many windows were crossed and where to read why (`last_errors`); `coverage.complete` stays true with gaps.
ac3: `bite config set index-exclude notes,messages` stores the list (Mail and unknown words refused naming the valid ones, empty clears); a crawl is started with `--skip-mirrors`; the worker does not run those mirrors.
ac4: an excluded source is listed in `coverage` as `excluded`, never counts against `coverage.complete`, and the hints for Notes and Messages name the setting; an end-to-end test shows `complete: true` with Notes excluded and Notes never run.
ac5: docs/RELEASES_NOTES.md lists the v0.6.0 commits it omitted (#120, #121) and the 0.6.1 entry; the release is cut only after cargo test --workspace --release --no-fail-fast passes.
