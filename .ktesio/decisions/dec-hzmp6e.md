+++
id = "dec-hzmp6e"
kind = "decision"
title = "While the indexer is on duty, a Mail search through bite mcp starts no crawl; on duty means registered, and its..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
supersedes = ["asm-qnczwx"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "scope"]
subject = "how-an-mcp-server-knows-an-agent-is-registered"
+++

...daemon alive or registered a moment ago

Supersedes the assumption that the plist alone decides. Taken without asking, on a reviewer's finding: a registered agent whose daemon never came up (launchd refused it, or let go of it by hand) would have left nothing that starts a crawl, and the index would have gone stale with nobody saying so. The indexer is on duty while an agent is registered and its daemon is alive (the heartbeat's pid, probed the way `indexer` in `bite index status` probes it) or it was registered within the starting window. Registered with no daemon beyond that window, a server starts crawls again, as with no agent at all: a daemon that is not there cannot be raced. The server asks nothing until the plist exists, and then one heartbeat read and a cached probe per Mail search.
