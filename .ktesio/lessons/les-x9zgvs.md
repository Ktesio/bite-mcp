+++
id = "les-x9zgvs"
kind = "lesson"
title = "A test that starts a daemon or a crawl holds it in a guard"
created = "2026-12-08"
paths = ["crates/bite-mcp/tests/daemon.rs"]
tags = ["testing"]
+++

What went wrong: the daemon's end-to-end tests started daemons with `--interval-secs 60` and only stopped them on the success path. Every run that failed at an assertion after the start left its daemon ticking for good in a temp HOME that was already deleted; thirteen accumulated in one session. What to do instead: wrap a spawned process in a guard whose `Drop` kills and waits for it (the `Daemon` and `Home` guards in tests/daemon.rs), so however a test ends nothing outlives it; and when cleaning up by pid, pass the list through `xargs`, since zsh does not word-split an unquoted variable and `kill` silently fails on it. Example: `let child = Daemon::start(home.daemon("fail", &["--interval-secs", "60"]));` then `stop(child, 2)` on the success path, the guard on every other.
