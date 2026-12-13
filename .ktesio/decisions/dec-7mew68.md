+++
id = "dec-7mew68"
kind = "decision"
title = "Binaries are installed by temp file, sign, rename; one install at a time under install.lock"
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-2bv5fr"]
paths = ["crates/bite-mcp/src/helper.rs", "docs/configuration.md"]
tags = ["unattended", "resilience", "install"]
+++

Taken on the slc-vxxn2b review (R6), 2026-12-10, refining dec-2bv5fr. `helper::place` copies to `.<name>.installing-<pid>-<seq>` in the same folder (create_new, O_NOFOLLOW, 0700), syncs, sets 0755, ad-hoc signs with `--identifier <installed name>` (codesign would otherwise take the temp name), then renames over the destination; a failure removes the temp. Both the helper and the worker go through it, the install marker after, the worker stamp last. A spawn (server, `index rebuild`) sees the old binary or the new one, never half of one or unsigned, and a running worker keeps its inode (no Killed: 9). `install_helper` (and `ensure_helper`'s install paths, which look at the stable path again once they hold it) takes an exclusive flock on `install.lock` in the data dir (0600, O_NOFOLLOW) for the whole install; a second waits up to `INSTALL_LOCK_WAIT` (20 min) polling every 100 ms, then fails with an error that names `bite install-helper --force`.
