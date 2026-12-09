+++
id = "asm-b56ame"
kind = "assumption"
title = "A blocked state ends a start like a terminal write, so a probe that blocks is never counted as a silent failure"
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["permissions"]
confidence = 0.85
leash = 2
+++

Made without asking on 2026-12-09. `Seen.terminal` now includes `blocked` (the worker's own isTerminalState already does). Without it every re-probe the daemon started, which writes `blocked` and exits, would read as a start that left no terminal state and add one to the heartbeat's silent failures, so a block of an hour would turn the first real failure after it into a deep backoff, against dec-39q2g1 (a block is not a failure). `account_last_start` reads it as EndedBadly, which leaves the silent count as it was and adds nothing. Revisit if the silent-failure accounting gains a third ending.
