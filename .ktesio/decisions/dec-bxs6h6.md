+++
id = "dec-bxs6h6"
kind = "decision"
title = "The heartbeat names no path: what a daemon prints when it steps aside stays on its own stdout"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["privacy", "security"]
subject = "the-heartbeat-names-no-path"
+++

Taken without asking, on a security reviewer's finding. `index_status` hands the heartbeat's `detail` to every MCP client, and the heartbeat held no path before. When a daemon steps aside it writes `detail.stepped_aside` with a `reason` and names the version that wrote it, as the intent asks; the path of the replaced `bite` is printed by `bite daemon run` on stdout, for whoever runs it by hand. The daemon also watches the path it was started by, when that is another absolute path: on Linux `current_exe` resolves symlinks, so a package manager's link is only in the second.
