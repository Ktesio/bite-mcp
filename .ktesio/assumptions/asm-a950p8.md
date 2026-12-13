+++
id = "asm-a950p8"
kind = "assumption"
title = "The Notes mirror's small calls: a dateless note is always read, -600 at the check is app_not_running, a non-zero..."
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-86v03a", "depends_on:dec-agt5y6"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/NotesMirror.swift"]
tags = ["unattended", "notes"]
confidence = 0.75
leash = 3
+++

...code is needs_permission

Taken without asking while building tsk-f2t261. (1) A note with no modification date is read on every pass (skipping it under a watermark could skip it for good). (2) A Notes that quits between the running check and the permission check (code -600) is `app_not_running`; nil is `timeout`; any other non-zero code is `needs_permission`. (3) The ScriptingBridge read sets an SBApplicationDelegate so a failed event is recorded and thrown as `read_failed` instead of raising an ObjC exception, and re-checks that Notes still runs after every event batch, throwing (read_failed) when it quit, since a further event would open it again. (4) Dates are read per note (one event each) before any body; no bulk element-array fetch is relied on. (5) Every folder is read, Recently Deleted included, as the helper's live tools do. (6) An empty account or folder name is staged as null.
