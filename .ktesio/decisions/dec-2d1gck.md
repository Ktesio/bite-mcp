+++
id = "dec-2d1gck"
kind = "decision"
title = "The agent's plist also sets ProcessType to Background, and no log paths"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
supersedes = ["dec-hrwvsd"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "scope"]
subject = "keys-plist-beyond-label-programarguments-keepalive"
+++

Restated: the reason given first for the missing log paths was wrong (it said the daemon prints to stderr only when a heartbeat cannot be written; a tick's ingest and fold print too). Taken without asking. Label, ProgramArguments, KeepAlive and RunAtLoad are what the intent names. ProcessType Background is added so launchd gives the indexer, and the crawls it starts, low priority against whatever the person is doing: an indexer must never be what makes the Mac feel slow. No StandardOutPath or StandardErrorPath: the daemon prints a JSON object when it exits and whatever the index layers print during a tick, so a file would grow without anyone rotating it; what a tick did and ran into is in the heartbeat, which `bite index status` shows, and docs/configuration.md says the agent keeps no log. A unit test pins the key set, so a later key is a deliberate change.
