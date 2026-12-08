+++
id = "les-6bs2af"
kind = "lesson"
title = "Write a follow-up's commit message from what it will hold, after looking"
created = "2026-12-08"
tags = ["commits"]
+++

What went wrong: four commit messages in one slice said things their commits did not hold. One described a file that the verify left out (it went into the next commit), one said "forty rows" where the table had thirty-seven, one said tests exercised code that a later task added, and one did not mention a test file that the follow-up had swept in. What to do instead: a follow-up on a done task commits every changed file of every done task in the slice and every staged path, so before `ktb verify --commit` run `git status --short` and `git diff --stat`, and write the message from that list. Use `type(scope):` as the history does, and say only what the diff holds. Rewriting messages afterwards is not free: ktb's records point at the commit ids. Example: `fix(daemon): follow-up in daemon.rs: a cancel skips the backoff` with a body drawn from `git show --stat` of the same commit.
