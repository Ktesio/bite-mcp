+++
id = "les-es48km"
kind = "lesson"
title = "A stand-in for launchctl must answer with launchd's own exit codes, or it hides what the code cannot tell apart"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/tests/common/mod.rs"]
tags = ["testing", "launchd"]
subject = "launchctl-stand-in-exit-codes"
+++

What went wrong: the recording stand-in answered `bootout` with success for a label it did not hold, and the code read every non-zero exit alike, so a refused `bootout` looked like "nothing was held" and an uninstall reported success while launchd still held the agent. What to do instead: measure the real tool's answers before writing the stand-in (`launchctl print gui/<uid>/<none>` exits 113, `bootout` for one exits 3, `print` for a missing domain 112), make the stand-in mirror them, and give the code a branch per answer; only the measured codes are answers, the rest is an error. Example: `held` and `bootout` in login_item.rs, and the stand-in's `case` in tests/common/mod.rs. A real launchd run, in a throwaway HOME with a proof label, is what shows that `bootout` returns before the service is always gone.
