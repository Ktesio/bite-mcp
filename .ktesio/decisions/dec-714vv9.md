+++
id = "dec-714vv9"
kind = "decision"
title = "Tests reach launchctl through BITE_LAUNCHCTL, accepted only as an absolute path"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/tests/common/mod.rs"]
tags = ["unattended", "testing"]
subject = "how-tests-reach-launchctl"
+++

Taken without asking. The way `BITE_HELPER_BIN` stands in for the helper: `launchctl_path()` is `/bin/launchctl`, or `BITE_LAUNCHCTL` when it is absolute and exists; a relative value is refused with an error, and nothing is ever looked up on PATH. The tests point it at a shell script that appends its arguments to a log and answers `print` from a marker file, so every call is asserted by its exact arguments and no test registers a real agent.
