+++
id = "dec-0z2t2q"
kind = "decision"
title = "The hint names the first thing a person can fix, in a fixed order: indexer not installed, daemon by hand, indexer..."
created = "2026-12-08"
links = ["implements:int-6e1r07"]
paths = ["crates/bite-mcp/src/index.rs"]
tags = ["unattended", "ux", "schema"]
subject = "hint-rules-their-order"
+++

...not running, a permission, an unreadable crawl state, Mail not answering, a failed tick or crawl, backoff, pending batches

Taken without asking on 2026-12-08, while nobody could answer. `hint` is one string naming the first thing a person can fix, in this order: no agent is registered (`bite daemon install`, and when a daemon someone runs by hand is alive, to stop it first); an agent is registered and the daemon that is alive was run by hand (stop it, or `bite daemon uninstall`); registered and not running (`launchctl print gui/<uid>/dev.ktesio.bite.indexer` says why; then `bite daemon uninstall` and `bite daemon install`); a source needs a permission, Full Disk Access or an app that is not running (`bite doctor --fix`, or open the app); the crawl state cannot be read (move `crawl-state.json` out of the data dir and run `bite index rebuild --full`); Mail is not answering the crawler (open Mail, and approve its automation prompt); the last tick failed (its error); the last crawl failed (`last_crawl.window` says why; `bite index rebuild --full` starts one now); crawls are in backoff; staged or quarantined batches. It is absent when nothing matches. Over one hint per problem joined: shorter, and the order of the commands is clear. A hint names no local path, like `indexer.detail`: the answer reaches every client.
