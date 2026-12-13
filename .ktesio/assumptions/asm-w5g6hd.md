+++
id = "asm-w5g6hd"
kind = "assumption"
title = "A string index_exclude is split on commas, an unreadable-but-present config.toml fails closed, and bite config get..."
created = "2026-12-10"
links = ["implements:int-qb8863"]
paths = ["crates/bite-core/src/config.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/doctor.rs"]
tags = ["config"]
confidence = 0.75
leash = 2
+++

...errors on a config it cannot read

Calls made without asking in the slc-t0kfhy review fixes. (1) The brief said a string value is a one-item list; each string (in a string or array value) is also split on commas, so `index_exclude = "notes,messages"` excludes both rather than nothing (no source name holds a comma, so a one-word string reads as asked). (2) config.toml that exists but cannot be read at all (permission, a folder in its place) is treated like invalid TOML: all five left out. (3) The hint tells the person to run `bite config get`, which used to print the defaults for a broken file; it now fails with "config.toml cannot be read: <toml error>" (no path) when the file does not parse as the config, a wrong-typed key included. Limit left: the Mail probe `bite doctor --fix` may still run (`Mirrors.askForAccess`) asks every undecided source, excluded ones included; doctor only stops asking/opening panes for them.
