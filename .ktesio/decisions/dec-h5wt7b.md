+++
id = "dec-h5wt7b"
kind = "decision"
title = "bite doctor reports crawl_block only while the crawl is blocked and no crawler is alive, in tokens, and --fix opens..."
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-83tkc1"]
paths = ["crates/bite-mcp/src/doctor.rs", "docs/permissions.md", "crates/bite-mcp/tests/login_item.rs"]
tags = ["unattended", "status", "tcc"]
+++

...panes through /usr/bin/open

Taken without asking on 2026-12-09. `crawl_block` in `bite doctor --json` is `{reason, probe, age_ms}` (every key always there) while `crawl-state.json` says `blocked` and `index::crawl_running()` finds no crawler, else `null`; a live crawler is the indexer's re-probe and writes its own word. `reason` is the state's token or `unknown`, `probe` a token or null (dec-39q2g1, dec-8rh1vh). Any reason counts as one problem (exit 2); the fix differs: `needs_permission` with the indexer registered opens `Privacy_Automation` (once, deduped with the apps' panes) and calls `run_probe_as_indexer`; not registered, the pane and "run `bite daemon install` first", no launchctl; no launchd, the pane only; `mail_not_running` and other reasons, the hint only. Counting and the fix are pure (`crawl_block_from`, `problems_with_crawl_block`, `block_fix`, `panes_to_open`). Panes are now opened with `/usr/bin/open`, never a PATH lookup, or with `BITE_OPEN` when it is an absolute path to a file, so the end-to-end tests stand in for it as they do for launchctl and no test opens System Settings.
