+++
id = "les-ce7jfv"
kind = "lesson"
title = "A state that depends on a time window is the test's to open and close"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/tests/login_item.rs"]
tags = ["testing", "timing"]
+++

What went wrong: two tests asserted `starting`, a state that lasts 30 s from the plist's time, after waits whose budget was longer than the window; on a loaded machine the window closed between the command and the check and the tests failed for no defect. What to do instead: the test dates the file itself (`set_plist_time(plist, now)` for inside the window, an hour ago for outside) right before the assertion, and the end-to-end run of the whole slice is what shows whether a wait can outlast a window. The same goes for any "for N seconds after X" state: give the test the clock.
