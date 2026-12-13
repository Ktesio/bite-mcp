+++
id = "dec-wrnvnq"
kind = "decision"
title = "A source's hint says what to do per reason: a permission, then Full Disk Access, then a timeout, then an app to open"
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-0z2t2q", "depends_on:dec-b3hffa"]
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["ux", "status", "tcc"]
+++

Taken without asking on 2026-12-09, inside dec-0z2t2q's slot for what a source is missing. The hint's source slot checks, in order: `needs_permission` or `read_failed` (the existing sentence: `bite doctor --fix` opens the pane to grant it); `full_disk_access` ("<apps> needs Full Disk Access, which nothing can ask for: add the indexer's program (`bite daemon status` names it) in System Settings > Privacy & Security > Full Disk Access, a pane `bite doctor --fix` opens"); `timeout`; `app_not_running` ("open <apps>: it is not running, and bite never opens it; the next pass reads it"). A permission comes before Full Disk Access because the probe `--fix` runs for it is the step with a dialog to answer; the Full Disk Access sentence names the program by the command that prints it, so no local path reaches a client. `full_disk_access` left the refused group: "access was refused or the read failed" told a person to grant something no dialog offers.
