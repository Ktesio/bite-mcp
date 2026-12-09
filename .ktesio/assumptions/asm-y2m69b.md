+++
id = "asm-y2m69b"
kind = "assumption"
title = "A mirror granted by the probe is picked up at the indexer's next scheduled crawl, not at once; doctor --fix reads..."
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/src/probe.rs", "crates/bite-mcp/src/doctor.rs"]
tags = ["unattended", "permissions"]
confidence = 0.7
leash = 3
+++

...the mirrors record whatever the crawl's liveness

Assumed while closing the mirrors gap: `bite daemon probe` stamps `access-granted` only for a Mail grant, so a Calendar, Reminders or Contacts grant waits for the indexer's next due crawl to be mirrored (the stderr says "the indexer picks it up on its own", not "within minutes"). `--fix` selects mirrors from the crawl state's `mirrors` record without checking whether a crawler is alive: a live pass rewrites entries to `pending` first, so a `needs_permission` entry always comes from a mirror that ran and was refused. If a person expects the mirror to fill at once, the stamp would have to cover mirror grants too.
