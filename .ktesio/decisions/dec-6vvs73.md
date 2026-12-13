+++
id = "dec-6vvs73"
kind = "decision"
title = "A per-user launchd agent runs the indexer, installed only by an explicit command; MCP servers leave crawls to it..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
supersedes = ["dec-265kh7"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/cli.rs", "crates/bite-mcp/src/doctor.rs"]
tags = ["public-api", "tcc", "resilience", "confirmed"]
subject = "indexer-residency"
+++

...while it is on duty

Islam chose a launchd agent installed by `bite daemon install` and by `bite setup`, kept alive and started at login, over an agent written automatically on the first `bite mcp` start and over an elected MCP server with no system service. Reasons: it must run while no client is open, come back after crashes and logout, and hold one stable macOS permission identity. The process that sends Apple Events to the apps runs under launchd at a stable path, so its grants attach to one identity and survive upgrades, the rule the helper already follows. Restated after the login item slice, which Islam confirmed on 2026-12-08: while the indexer is on duty (an agent is registered, and its daemon is alive and ticking, or it was registered a moment ago; dec-b838xx), `bite mcp` servers stop starting crawls themselves; otherwise the lazy spawn stays as the fallback.
