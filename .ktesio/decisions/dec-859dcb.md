+++
id = "dec-859dcb"
kind = "decision"
title = "Only a bite that only root or this account can change is registered as the indexer's login item"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/toolchain.rs"]
tags = ["security", "scope"]
subject = "a-login-item-runs-only-a-bite-nobody-else-can-change"
+++

Taken without asking, on a security reviewer's finding. A login item runs at every login, so a `bite` in a folder other accounts can write would let one of them replace it and have something else run as this account. `bite daemon install` and `bite setup` hold the program to the rules the toolchain lookup holds `swiftc` to: the file, and every folder on the way to it, is root's or this account's and is not writable by group or others. A symlink is followed and where it leads is held to the same, so a package manager's `bin/bite` is fine. The same holds for `~/Library` and `~/Library/LaunchAgents`, which are created 0700 and 0755 when missing. The plist's program path must be absolute text a plist can hold. Root over another account's home folder (`sudo` keeps HOME on macOS) and a relative HOME are refused before anything is written. A build in a checkout is registered, with a note on stderr that every `cargo build` restarts the indexer and `cargo clean` leaves it nothing to run.
