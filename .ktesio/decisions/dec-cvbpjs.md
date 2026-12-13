+++
id = "dec-cvbpjs"
kind = "decision"
title = "bite daemon uninstall always boots the label out and says whether launchd held it"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "scope"]
subject = "how-bite-daemon-uninstall-treats-label"
+++

Taken without asking. `bootout` is called whatever `print` would have said: one launchctl call whatever the state, the plist is removed after it, and the JSON reports `booted_out` as launchd's answer. Asking `print` first would leave a job running that `print` could not see. When nothing is registered launchctl answers "Could not find service" and the command still exits 0: an indexer that is already gone is what was asked for.
