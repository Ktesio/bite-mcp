+++
id = "les-nn5g4b"
kind = "lesson"
title = "A negative assertion about a spawned process rests on what the spawner writes before it answers, not on a sleep"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/tests/mcp_smoke.rs"]
tags = ["testing", "process"]
+++

What went wrong: tests that prove "no crawl was started" waited two seconds and counted the worker's own record, which the worker writes only once it runs; on a loaded machine a wrongly started crawl could land after the window and the test would pass for the wrong reason. What to do instead: find what the spawner writes synchronously before it returns (here `crawl.pid`, written by `spawn_crawl` before the tool answers) and assert it did not change across the call, with the worker's record as a second look; and for a positive wait, repeat the action that should trigger it inside the wait instead of sleeping first (the server's five-second alive cache made one search too early).
