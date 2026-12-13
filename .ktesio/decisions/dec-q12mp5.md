+++
id = "dec-q12mp5"
kind = "decision"
title = "bite daemon status tells the daemon launchd started from one someone runs by hand"
created = "2026-12-08"
links = ["depends_on:int-6e1r07"]
supersedes = ["qst-syr5wh"]
paths = ["crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/daemon.rs"]
tags = ["confirmed", "release", "status", "ux"]
+++

Islam's answer, when asked on 2026-12-08, to the question the adversarial review of the login item raised. With an agent registered and a `bite daemon run` started by hand as well, the hand-run daemon holds the lock and launchd's copy gives way every few seconds, while `alive` and `running` describe the hand-run one. The status intent records in the heartbeat whether launchd started the daemon (parent pid 1, or XPC_SERVICE_NAME) and has `bite daemon status` and `bite doctor` say "daemon by hand: stop it or uninstall".
