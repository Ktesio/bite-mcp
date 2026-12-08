+++
id = "dec-bv63ny"
kind = "decision"
title = "Only a bite that only root or this account can change, on a volume that does not ignore ownership, is registered as..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
supersedes = ["dec-859dcb"]
paths = ["crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/toolchain.rs"]
tags = ["security", "scope"]
+++

...the indexer's login item

Restated after a second review, which found the rule blind in three places. Taken without asking. A login item runs at every login, so a `bite` that another account could replace would let it run something as this account. `bite daemon install` and `bite setup` hold the program to the rules the toolchain lookup holds `swiftc` to: the file, and every folder on the way to it, is root's or this account's and not writable by group or others; the file is not setuid or setgid; the path is checked as it is written, symlinked folders included, since a symlink is an entry in the folder it was written in; and the volume must not ignore ownership (the default for external disks), where every file counts as the caller's own, which is asked of `statfs` and refused by the volume's name. The same holds for `~/Library` and `~/Library/LaunchAgents`, in every plan and before launchd is asked anything, and those are created 0700 and 0755 when missing. The program path must be absolute text a plist can hold, with no carriage return (a plist reader turns it into a line feed). Root over another account's home folder (`sudo` keeps HOME on macOS) refuses `bite daemon install`, `bite daemon uninstall` and `bite setup` before anything is written; a relative or unknown HOME is refused for a change. With HOME somewhere else than the account's home folder, launchd would read another `LaunchAgents` at the next login, so `install` prints a note. A build in a checkout is registered with a note that every `cargo build` restarts the indexer and `cargo clean` leaves it nothing to run.
