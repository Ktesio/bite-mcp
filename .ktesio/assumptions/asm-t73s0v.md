+++
id = "asm-t73s0v"
kind = "assumption"
title = "Mail's real column names fit [A-Za-z0-9_]{1,64}, and 10 s / 60 s are enough for the plain and schema probes"
created = "2026-12-11"
links = ["implements:int-bc6pqk"]
paths = ["crates/bite-mcp/src/doctor.rs"]
tags = ["mail", "schema"]
confidence = 0.75
leash = 3
+++

Taken without asking in tsk-26ajx2. The brief held table names to `[A-Za-z0-9_]{1,64}`; doctor holds column names to the same pattern, since a column name is as free-form as a value could be. If the real Envelope Index on macOS 27 has a column with another character (a space, a dot), `bite doctor --mail-disk` refuses the whole report and the layout cannot be learned from it: widen the pattern then, not the check. The plain probe (open and read names, no counts) gets 10 s from `bite doctor`; the schema probe gets 60 s for COUNT(*) on every table of a large mailbox. A slower machine shows a null terminal view or `the probe did not finish in time`.
