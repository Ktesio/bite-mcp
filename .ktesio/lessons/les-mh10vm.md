+++
id = "les-mh10vm"
kind = "lesson"
title = "An ownership check is blind on a volume that ignores ownership: ask statfs before trusting one"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["security", "hardening"]
+++

What went wrong: the trust rules for the login item (root's or this account's, not writable by others) were reviewed as complete, and a second reviewer showed they say nothing on a volume with "Ignore ownership on this volume", the default for external and network disks: the kernel reports every file as the caller's own and grants access as owner, so a program anyone can write passes. The same review showed that only the canonical chain had been checked, so a symlinked folder written in a folder others can write slipped through. What to do instead: before trusting ownership, ask the volume (`libc::statfs`, `f_flags & MNT_IGNORE_OWNERSHIP`) and refuse by the volume's name; check the path as it is written, each component's real folder included; and refuse setuid bits. Example: `owned_folder`, `trusted_as_written` and `trusted_owner` in login_item.rs.
