+++
id = "les-gwt591"
kind = "lesson"
title = "Run the whole test target before a verify, not a name filter"
created = "2026-12-08"
tags = ["testing"]
+++

What went wrong: a new unit test was checked with `cargo test -- <name filter>` whose pattern did not match its name, so it never ran while the change was being verified; the workspace lane caught it later, and it had a real bug (a saturating subtraction read a stamp from a clock that had stepped back as "just written"). What to do instead: run the target whole (`cargo test -p bite-mcp --bin bite`) before `ktb verify`, and use a name filter only to re-run something that just failed. Give a test that must not hang a deadline of its own: the accessors test in index.rs runs on a thread with `recv_timeout`, because the first version locked one mutex twice. Example: `cargo test -p bite-mcp --bin bite -- a_pidfile_written` misses `a_pidfile_written_moments_ago_belongs_to_a_crawl_still_starting` only if the pattern is wrong; the whole target does not.
