+++
id = "dec-xv1qm1"
kind = "decision"
title = "bite daemon run stops on SIGTERM and SIGINT through libc"
created = "2026-12-07"
supersedes = ["qst-cx9c36"]
paths = ["crates/bite-mcp/Cargo.toml"]
tags = ["deps"]
subject = "how-bite-daemon-run-stops-sigterm"
+++

Islam chose `libc`, already in the dependency graph through fs2 and tokio, promoted to a regular dependency of bite-mcp, over the signal-hook crate and over no handling: no crate is added, and a handler that only sets an AtomicBool is async-signal-safe. Sleeps and the post-spawn wait poll that flag.
