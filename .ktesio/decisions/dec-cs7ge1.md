+++
id = "dec-cs7ge1"
kind = "decision"
title = "A second bite daemon run is refused with running_elsewhere and the holder's pid"
created = "2026-12-08"
supersedes = ["dec-34snx9"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["resilience"]
subject = "whether-second-bite-daemon-run-refused"
+++

Islam confirmed: a second `bite daemon run` exits 1 at once with `running_elsewhere` and the holder's pid. The lock is `.daemon.lock` in the data dir, an flock the kernel drops when the holder dies, so a crashed daemon leaves no stale lock. Only a plain file is locked and the open refuses to follow a symlink; a lock another account left behind is replaced; root is refused over another account's data dir; only "would block" means another daemon, and its pid is named only when that process is alive.
