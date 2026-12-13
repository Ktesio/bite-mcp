+++
id = "les-kywp67"
kind = "lesson"
title = "Command::output waits for every inherited pipe, so a background job in a child script silently extends the call"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/tests/common/mod.rs"]
tags = ["testing", "process"]
subject = "command-output-waits-for-inherited-pipes"
+++

What went wrong: the stand-in delayed its release in a background subshell, and `Command::output()` in bite waited for that subshell's inherited stdout and stderr, so the delay collapsed into the call it was meant to follow and the test saw launchd let go at once. What to do instead: a background job a script leaves behind gets `</dev/null >/dev/null 2>&1`, or it must not outlive the script; and a test that depends on a delay asserts on the sequence it produces (here: the `print` calls between `bootout` and `bootstrap`), not only on the end state.
