+++
id = "dec-g76mvh"
kind = "decision"
title = "bite daemon status names the registered agent's program, read from its plist; the Full Disk Access hint names it by..."
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-wrnvnq", "depends_on:dec-6z25pd", "depends_on:dec-8rh1vh"]
paths = ["crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/doctor.rs", "docs/configuration.md", "docs/permissions.md", "docs/protocol.md", "docs/setup.md"]
tags = ["status", "tcc", "ux", "privacy"]
+++

...that key, never by path

Taken on 2026-12-09 in the review-fix round of slc-hcae65, refining dec-wrnvnq and dec-6z25pd. `AgentStatus` (and so `bite daemon status` and `indexer` in `bite doctor --json`) gains `program`: the absolute path of the `bite` the registered agent runs, read from the installed plist as a plain file of at most 1 MiB, never through a link (`read_state_file`), taking the first string of `ProgramArguments` that `agent_plist` wrote, un-escaping only the entities `xml` writes, and holding it to `plist_program` (absolute, no control character). Null with no launchd, no agent registered, or a plist that cannot be read or names no such path. `bite index status` does not repeat it (dec-8rh1vh). The source hint and `bite doctor --fix` now say: add the `bite` that `bite daemon status` names under `program` (the crawl worker runs under it); the doctor note adds that the grant goes to that `bite`, not to `bite-crawl`. Separately, `--fix`'s list of dialogs to answer names Notes as "Notes (with Notes open)", since a closed Notes answers -600 and raises no dialog.
