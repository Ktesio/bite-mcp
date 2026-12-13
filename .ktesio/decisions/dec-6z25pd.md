+++
id = "dec-6z25pd"
kind = "decision"
title = "bite doctor --fix opens Privacy_AllFiles for a mirror that says full_disk_access and runs no probe for it; Notes..."
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-b3hffa", "depends_on:dec-83tkc1"]
paths = ["crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/tests/login_item.rs", "docs/permissions.md"]
tags = ["tcc", "permissions", "ux"]
+++

...joins the mirrors the probe asks for

Taken without asking on 2026-12-09, as dec-b3hffa and dec-83tkc1 left it for the Notes and Messages part. When the crawl state's `mirrors` record names `full_disk_access` for any mirror (Messages writes it), `--fix` opens `x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles`, deduped with the other panes, and prints to stderr that nothing can ask for it and the indexer's program (`bite daemon status` names it) is added by hand. That alone asks launchd nothing: the probe has no dialog for Full Disk Access. The mirrors the probe asks for are Calendar, Reminders, Contacts and Notes (`ASKED_MIRRORS`); a Notes `needs_permission` opens the Automation pane, once with Mail's, and the probe asks for Notes' automation. Messages is never in that list. A mirror that needs a permission or Full Disk Access stays coverage, not a problem: the exit code counts only the crawl block.
