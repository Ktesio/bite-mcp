+++
id = "les-pp1tw5"
kind = "lesson"
title = "Run the whole test target before a verify, not a name filter"
created = "2026-12-08"
supersedes = ["les-gwt591"]
tags = ["testing"]
+++

What went wrong: a new unit test was checked with `cargo test -- pidfile_is_starting`, the name of the function under test, while the test itself was called `a_pidfile_written_moments_ago_belongs_to_a_crawl_still_starting`. The filter matched nothing of it, so it never ran while the change was being verified. The workspace lane caught it later, and it had a real bug: a saturating subtraction read a stamp from a clock that had stepped back as "just written". What to do instead: run the target whole (`cargo test -p bite-mcp --bin bite`) before `ktb verify`, and use a name filter only to re-run something that just failed; a filter that selects fewer tests than expected is a warning, not a pass. Give a test that must not hang a deadline of its own: the accessors test in index.rs runs on a thread with `recv_timeout`, because its first version locked one mutex twice.
