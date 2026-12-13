+++
id = "asm-fvp9yn"
kind = "assumption"
title = "bite daemon probe waits 30 minutes: the worker now asks up to five dialogs, Notes included"
created = "2026-12-09"
links = ["implements:int-zaz9hs"]
paths = ["crates/bite-mcp/src/probe.rs", "docs/permissions.md"]
tags = ["permissions", "tcc"]
confidence = 0.8
leash = 2
+++

Changed without asking on 2026-12-09. `probe::DEADLINE` was 25 minutes for four dialogs (Mail, Calendar, Reminders, Contacts) of five minutes each plus five of slack; the Notes mirror's commit (713f11e) made `bite-crawl --probe-mail --ask` also ask for Notes' automation under its own five-minute deadline, which left no slack, so a Mail grant could end `timed_out` with no stamp. It is now 30 minutes (5 x 5 plus 5), pinned by `the_deadline_covers_five_dialogs_in_a_row`, and docs/permissions.md says 30 minutes and five dialogs. Messages adds no dialog. Alternative: keep 25 and accept the edge case.
