+++
id = "ctl-f5x5c5"
kind = "control"
title = "No dead-code allowance waits for a later task"
created = "2026-12-08"
paths = ["crates/bite-mcp/src"]
check = '''! git grep -n -E 'allow\(dead_code\)\].*(later task|until the|for now)' -- crates'''
severity = "warn"
+++

A task that lands a piece of a module ahead of its callers marks it `allow(dead_code)` with a reason naming the task that will remove it. In the daemon slice three of those were still there after the task they named had landed, each saying "a later task of the slice adds" about code that existed. A stale allowance hides the next real dead code. Keep the allowance on the item with its reason, and when the caller lands, delete it in that same task; this check fails while one says it is waiting. Example: `#[allow(dead_code)] // written by the run loop, a later task of the slice adds` left on `write_heartbeat` after `run` called it.
