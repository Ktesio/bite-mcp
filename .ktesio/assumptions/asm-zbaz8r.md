+++
id = "asm-zbaz8r"
kind = "assumption"
title = "A failed worker install holds 15 minutes, then 30, 60, doubling from the first failure: install_hold_ms(n) =..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-2bv5fr", "depends_on:dec-vn80f8"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience", "install"]
confidence = 0.75
leash = 3
+++

...backoff_ms(n + 4, cap)

Made without asking on 2026-12-09 in tsk-08hwng. The brief said both "backoff_ms(install_failures) ... 15 minutes at first" and "retried 15 minutes, 30, 60". `backoff_ms(n)` is flat at 15 minutes until n = 5, so a literal `backoff_ms(install_failures)` would retry a missing toolchain every 15 minutes five times before doubling. `install_hold_ms(n, cap)` reuses the same pure function and cap, shifted to its first doubling rung (`n + MAX_EAGER_FAILURES - 1`), so the holds are 15, 30, 60 minutes ... up to `auto_refresh_hours`, as dec-2bv5fr says ("15 minutes doubling to the cap"). Counted from `install_last_ms`, the moment the failure was judged (the tick that found the install ended), not the attempt's start. Also: an install counts as failed when its process has ended and the worker is still not Ready; its exit code is not read, since `reap_finished_crawls` (waitpid -1) collects every child. A failure stamp more than the cap ahead of the clock holds nothing. Revisit if the doubling should start only after five install failures.
