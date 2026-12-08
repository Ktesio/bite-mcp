+++
id = "dec-b838xx"
kind = "decision"
title = "While the indexer is on duty, a Mail search through bite mcp starts no crawl; on duty means registered, and its..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
supersedes = ["dec-hzmp6e"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "scope"]
+++

...daemon alive and ticking or registered a moment ago

Restated after a second review. Taken without asking. The indexer is on duty while an agent is registered and its daemon is alive and ticked within the last quarter of an hour (the heartbeat's pid, probed the way `indexer` in `bite index status` probes it, and its age), or it was registered within the starting window. A daemon whose pid is up but that has not ticked for that long is wedged, and leaving the crawls to it would leave the index stale with nobody saying so; registered with no daemon beyond the window is the same case. Then a server starts crawls again, as with no agent at all: a daemon that is not there cannot be raced. Only where launchd is: nowhere else does a plist count. The server asks nothing until the plist exists, and then one heartbeat read and a cached probe per Mail search.
