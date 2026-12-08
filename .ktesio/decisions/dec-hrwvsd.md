+++
id = "dec-hrwvsd"
kind = "decision"
title = "The agent's plist also sets ProcessType to Background"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "scope"]
subject = "keys-plist-beyond-label-programarguments-keepalive"
+++

Taken without asking. Label, ProgramArguments, KeepAlive and RunAtLoad are what the intent names. ProcessType Background is added so launchd gives the indexer, and the crawls it starts, low priority against whatever the person is doing: an indexer must never be what makes the Mac feel slow. No StandardOutPath or StandardErrorPath: the daemon writes to stderr only when a heartbeat cannot be written, and a log file nobody rotates is worse than losing that line. A unit test pins the key set, so a later key is a deliberate change.
