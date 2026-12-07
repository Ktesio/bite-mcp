+++
id = "int-wnwg1w"
kind = "intent"
title = "The indexer is a login item that bite installs, shows and removes"
created = "2026-12-07"
+++

Why: the tick loop must run while no client is open, come back after logout, login and crashes, and hold one stable macOS permission identity, since grants attach to the app a process was launched from. For someone installing bite on a Mac. `bite daemon install`, `uninstall` and `status` manage a per-user launchd agent that runs `bite daemon run`; `bite setup` installs it and `bite doctor` reports it. Nothing is installed at OS level until one of those commands runs.
Out of scope: a system-wide or privileged install; platforms without launchd (the commands report unavailable there); changing how MCP servers behave when no agent is registered.
ac1: `bite daemon install` writes the plist under `~/Library/LaunchAgents` with its label, KeepAlive, RunAtLoad, a stable absolute program path and `daemon run` as arguments, bootstraps it through `/bin/launchctl`, and a second run changes no file and makes no bootstrap call.
ac2: the plist text comes from a pure function and a test pins its label and keys; every launchctl call takes an injected path and is asserted against a recording stand-in, never through PATH lookup.
ac3: `bite daemon uninstall` boots the agent out and removes the plist; `bite daemon status` prints JSON with `installed`, `alive`, `pid` and `version`.
ac4: `bite doctor` lists the indexer with its state and names `bite daemon install` when it is not installed; `bite setup` leaves it installed.
ac5: while an agent is registered, a Mail search through `bite mcp` starts no crawl; with none registered that path behaves as today (covered by the existing smoke tests).
ac6: when the `bite` on disk is not the one the daemon started (version or content differs), the daemon exits at its next tick so launchd starts the new one, and the heartbeat names the version that wrote it.
