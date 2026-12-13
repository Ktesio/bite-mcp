+++
id = "asm-qr055m"
kind = "assumption"
title = "Left from the review of slice slc-9zcyjv: a closed Rust vocabulary for reason tokens, submitting the plist's..."
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/src/probe.rs", "crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/daemon.rs"]
tags = ["permissions", "launchd", "review"]
confidence = 0.6
leash = 2
+++

...program, removing a pending probe, a GUI-domain submit

The review-fix round of slc-9zcyjv (int-s3zjz1) fixed the probe's exits, deadline and reader, the block's lifting and accounting, the lazy path's cooldown, and the copy, and on the caller's instruction left four findings for later: (1) `reason` tokens are checked for shape (`index::is_reason_token`), not against a closed Rust vocabulary, so an unknown token passes as a reason and is held 15 minutes; (2) `bite doctor --fix` submits the running `bite` (`login_item::program_path`) as the probe's program rather than the program the plist names, so a doctor run from another bite than the indexer's would put the grant on that one; (3) `run_probe_as_indexer` removes `<label>.probe` before every submit, which also ends a probe still waiting on a person from an earlier `--fix`; (4) the probe is submitted with `launchctl submit` into the default domain, not explicitly the GUI domain (`gui/<uid>`), and whether TCC credits its dialog to the indexer's program is unmeasured (asm-kh9pbn). Assumed acceptable for this part: each is a narrow case (an unknown token is still held, the usual install has one bite, a second --fix is a person's own act, submit was measured to work on macOS 27). Revisit before 0.6.0 ships or when any is seen in use.
