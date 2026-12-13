+++
id = "dec-zng00w"
kind = "decision"
title = "With no daemon alive, bite daemon status prints pid and version as null"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "ux"]
subject = "what-bite-daemon-status-prints-pid"
+++

Taken without asking. The keys speak about the daemon that is alive: `alive` false, `pid` null, `version` null. A version that is not running (the last heartbeat's) or that would run (this bite's, which may not be the one the plist points at) answers a question nobody asked. `bite index status` keeps showing the last heartbeat's version.
