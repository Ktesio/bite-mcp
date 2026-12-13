+++
id = "dec-7s1psv"
kind = "decision"
title = "A refusal from launchd is read for what it is, reported in its words, and never leaves a half-done registration or..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "resilience"]
subject = "what-launchd-answers-is-read-for-what-it-is"
+++

...removal

Taken without asking, on a correctness reviewer's finding, with the codes measured against this Mac's launchctl. `launchctl print gui/<uid>/<label>` exits 0 when the service is held, 113 when it is not, 112 when the account has no desktop session; `launchctl bootout` exits 0 when launchd let go and 3 when it held nothing. Only those are answers. Anything else is an error in launchd's words, with the `launchctl print` line that says more. Consequences: a rewritten plist is registered again only after launchd has let go of the old agent, and `bootout` returning is not proof that it has, so `print` is polled for up to 25 s (launchd's ExitTimeOut and a little); an uninstall whose `bootout` was refused removes the plist all the same, so nothing registers the indexer at the next login, and exits 1 saying launchd still holds it; a registration that was refused leaves the plist in place for the next run, which only registers it. A registration that wrote nothing dates the plist to now, so the starting window restarts.
