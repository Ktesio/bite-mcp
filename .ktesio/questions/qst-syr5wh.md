+++
id = "qst-syr5wh"
kind = "question"
title = "Should bite daemon status tell the daemon launchd started from one someone runs by hand?"
created = "2026-12-08"
links = ["depends_on:int-6e1r07"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["status", "ux"]
+++

Found by the adversarial review of the login item. With an agent registered and a `bite daemon run` started by hand as well, the hand-run daemon holds the lock and the agent's copy exits 1 every time launchd starts it. `alive` and `running` then describe the hand-run daemon, and nothing says so. `bite doctor` names a hand-run daemon only when no agent is registered. To decide in the status intent: record in the heartbeat whether launchd started the daemon (parent pid 1, or XPC_SERVICE_NAME) and say "daemon by hand; stop it or uninstall".
