+++
id = "dec-extdxw"
kind = "decision"
title = "A per-user launchd agent runs the indexer, installed only by an explicit command"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/cli.rs", "crates/bite-mcp/src/doctor.rs"]
tags = ["public-api", "tcc", "resilience"]
subject = "indexer-residency"
+++

Islam chose a launchd agent installed by `bite daemon install` and by `bite setup`, kept alive and started at login, over an agent written automatically on the first `bite mcp` start and over an elected MCP server with no system service. Reasons: it must run while no client is open, come back after crashes and logout, and hold one stable macOS permission identity. The process that sends Apple Events to the apps runs under launchd at a stable path, so its grants attach to one identity and survive upgrades, the rule the helper already follows. While an agent is registered, `bite mcp` servers stop starting crawls themselves; with none registered the current lazy spawn stays as the fallback.
