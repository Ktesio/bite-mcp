+++
id = "dec-mn9xnd"
kind = "decision"
title = "bite daemon run stops on SIGTERM and SIGINT through libc"
created = "2026-12-08"
supersedes = ["dec-xv1qm1"]
paths = ["crates/bite-mcp/Cargo.toml", "crates/bite-mcp/src/daemon.rs"]
tags = ["deps", "resilience"]
subject = "how-bite-daemon-run-stops-sigterm"
+++

Islam chose `libc`, already in the dependency graph through fs2 and tokio, promoted to a regular dependency of bite-mcp, over the signal-hook crate and over no handling: no crate is added. The handlers are installed with `sigaction`, `SA_RESTART` and an empty mask said explicitly (the C library's `signal` leaves the restart flag to the platform), before anything else the daemon does, so an early stop is a clean one. The first signal only sets an atomic flag, which every wait looks at between sleeps; the long steps of a tick finish first. A second signal restores the default disposition and raises again, through POSIX's async-signal-safe calls, so a daemon wedged in a long step can still be ended.
