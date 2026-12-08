+++
id = "dec-tezz3e"
kind = "decision"
title = "bite doctor counts a daemon run by hand under a registered agent as a problem"
created = "2026-12-08"
links = ["implements:int-6e1r07"]
paths = ["crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "ux", "status"]
subject = "daemon-by-hand-in-doctor"
+++

Taken without asking on 2026-12-08, while nobody could answer; how dec-q12mp5 shows in doctor. With an agent registered and the daemon that is alive one someone runs by hand, `bite doctor` counts it as a problem (exit 2) and prints the line dec-q12mp5 asks for: daemon by hand, stop it or uninstall. `bite daemon status` and `bite doctor --json` carry it as `by_hand: true`. Over a warning: launchd's own copy gives way every few seconds for as long as the hand-run daemon holds the lock, which is something that should work and does not, the same class as a registered agent with no daemon at all. A daemon run by hand under no agent stays the warning it was: nothing is racing it.
