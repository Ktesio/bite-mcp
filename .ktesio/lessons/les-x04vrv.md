+++
id = "les-x04vrv"
kind = "lesson"
title = "ktb verify --commit takes every changed file in the tree: split a slice built all at once with single-path stashes,..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["ktb", "git"]
+++

...and never reset without asserting HEAD

What went wrong: with a slice built locally and all of it in the tree, the first `ktb verify --commit` committed all 60 changed paths under the first task's message; undoing it to commit in pieces, a rerun of the script reset one commit too many (the first run had already undone it), moved HEAD below the previous merge and set aside more than intended. A backup commit, a stash and `git fsck` brought every file back, and the tree was compared with the backup before going on. What to do instead: stage nothing you do not want in the commit, and around each task's verify set the other paths aside with `git stash push -u -m "…" -- <paths>` (a pathspec stash, popped at once after), so each commit holds one task's files and its lanes run on exactly that tree; commit a doc a fence test reads together with the code it describes; a file no task names comes back as `left_out` and is added by hand; a script that resets asserts the expected HEAD first; and before dropping a stash compare every path it holds with what is on disk.
