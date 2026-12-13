+++
id = "qst-88afm0"
kind = "question"
title = "With the indexer registered, its daemon starts the crawls: how does bite doctor speak for the indexer's Mail grant..."
created = "2026-12-08"
links = ["depends_on:int-s3zjz1"]
paths = ["crates/bite-mcp/src/doctor.rs"]
tags = ["permissions", "tcc"]
+++

...instead of the terminal's?

Found by the adversarial review of the login item. macOS attributes an Apple Event to the responsible process. A crawl the launchd agent starts is the indexer's (`bite` at its path), so the one-time Mail automation prompt now comes from the indexer, right after `bite setup`, and the grant is the indexer's. `bite doctor` runs `bite-crawl --probe-mail` from wherever doctor runs, so with the indexer registered it speaks for the terminal's chain and can say `authorized` while the indexer's crawls are refused. docs/permissions.md and docs/setup.md say so. To decide in the permissions intent: have the daemon probe from its own tick and record the verdict in the heartbeat for doctor to read, or probe from the agent's chain.
