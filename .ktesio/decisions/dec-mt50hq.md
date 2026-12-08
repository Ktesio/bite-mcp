+++
id = "dec-mt50hq"
kind = "decision"
title = "The daemon probes Mail automation from its own tick and records the verdict in the heartbeat; bite doctor reports it..."
created = "2026-12-08"
links = ["depends_on:int-s3zjz1"]
supersedes = ["qst-88afm0"]
paths = ["crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/daemon.rs"]
tags = ["confirmed", "release", "permissions", "tcc"]
+++

...when the indexer is registered

Islam's answer, when asked on 2026-12-08, to the question the adversarial review of the login item raised. With the indexer registered its daemon starts the crawls, so macOS grants Mail automation to the indexer, while `bite doctor`'s probe runs where doctor runs and speaks for the terminal's chain. The permissions intent has the daemon run the Mail probe from its own tick (at start, and after a denied or failed crawl) and write the verdict into the heartbeat, which doctor reads whenever an agent is registered; the terminal's probe stays for when none is. docs/permissions.md and docs/setup.md describe the present behaviour until that lands.
