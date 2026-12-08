+++
id = "dec-mm7xww"
kind = "decision"
title = "An installed agent with no tick yet reads as starting for 30 seconds"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "ux"]
subject = "how-long-after-bite-daemon-install"
+++

Taken without asking. `bite setup` runs doctor at once after installing the agent, and a loaded Mac can take a few seconds to start the job, so for 30 seconds from the plist's write an installed agent with no live daemon is `starting`, not `not_running`: doctor then does not show a red line for a job launchd has not started yet. The window is a constant, and the state is a pure function of installed, the plist's age and alive, which a table test pins.
