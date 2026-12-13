+++
id = "dec-9c58g3"
kind = "decision"
title = "The launchd agent is labelled dev.ktesio.bite.indexer"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["unattended", "scope"]
subject = "label-launchd-agent"
+++

Taken without asking. The label is reverse-DNS of the product's site, then the product, then the piece: it reads as bite's in `launchctl print`, Activity Monitor and the system log, where a person looks for what is keeping Mail busy. It is a constant in login_item.rs, and the unit tests and the end-to-end tests pin it.
