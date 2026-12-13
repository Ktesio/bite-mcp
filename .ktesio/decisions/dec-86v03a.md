+++
id = "dec-86v03a"
kind = "decision"
title = "The Notes mirror reads through ScriptingBridge behind an injectable source and never launches Notes"
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-b3hffa", "depends_on:dec-erw75h"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift"]
tags = ["unattended", "notes", "permissions", "tcc"]
subject = "notes mirror source"
+++

Taken without asking on 2026-12-09, while nobody could answer. The crawl worker's Notes mirror (BiteCrawlCore) reads accounts, folders and notes through ScriptingBridge, the calls the helper's live tools use (the helper is a separate target the worker cannot import, so the few calls are repeated, not shared), behind a `NotesSource` protocol so a Swift test supplies a stand-in Notes and the real app is never touched. A closed Notes is `app_not_running` (checked with NSRunningApplication, no Apple Event, so bite never launches it), a refused or never-asked automation permission is `needs_permission` (the non-prompting `AEDeterminePermissionToAutomateTarget` for com.apple.Notes, generalized from the Mail check; only `bite daemon probe --ask` may ask), and a read that stopped halfway is `read_failed`. One record per note: app `notes`, id the note's id, container the folder, account, title, content the body as plain text (the HTML tags stripped, entities decoded, whitespace collapsed), `start_ms` the creation date and `updated_ms` the modification date. Over a shell out to osascript: a second transport the Mail worker already left behind.
