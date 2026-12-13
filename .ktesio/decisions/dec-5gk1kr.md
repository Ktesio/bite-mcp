+++
id = "dec-5gk1kr"
kind = "decision"
title = "A probe launchd ran removes its own one-shot job: launchctl submit keeps a job alive and keeps the first one under a..."
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-83tkc1"]
paths = ["crates/bite-mcp/src/probe.rs", "crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/dispatch.rs"]
tags = ["unattended", "tcc", "launchd"]
+++

...label

Taken without asking on 2026-12-09, on a measurement with a proof label on this Mac (macOS 27): a job given to `launchctl submit` is kept alive (launchd ran `/bin/sh -c 'date >> f; exit 0'` again about every 10 s, `properties = keepalive`), a second `submit` under a label launchd already holds exits 0 and keeps the first job's command, `launchctl remove` of a missing label exits 3, and a submitted job runs with HOME, USER, TMPDIR and PATH=/usr/bin:/bin:/usr/sbin:/sbin set, parent pid 1 and XPC_SERVICE_NAME=0 (not the label). So: `run_probe_as_indexer` removes `<label>.probe` before every submit (its failure ignored), and `bite daemon probe`, after printing its verdict, removes its own job when launchd started it (parent pid 1, `daemon::started_by_launchd`), as its last act, since launchd ends the process that asks; a job removing itself was measured to work. A probe a person runs from a shell asks nothing of launchd. Over a plist with KeepAlive false: a file written under LaunchAgents and removed for one run (dec-83tkc1). Not measured: whether TCC attributes the dialog of a submitted job's child to the submitted program (the grant's identity); that needs a person at the Mac.
