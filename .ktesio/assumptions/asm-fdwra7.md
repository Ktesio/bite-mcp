+++
id = "asm-fdwra7"
kind = "assumption"
title = "The 0.7.0 upgrade note sits as a bullet under CHANGELOG [Unreleased] ### Changed"
created = "2026-12-12"
paths = ["CHANGELOG.md", "README.md", "docs/setup.md"]
confidence = 0.8
leash = 2
+++

Taken without asking in tsk-p16wt0. Keep a Changelog has no upgrade heading and check_changelog.py only knows Added/Changed/Fixed/Security by convention, so the line "after `cargo install bite-mcp`, run `bite install-helper --force` (a running indexer does it itself); otherwise the old helper stays" is the one bullet of a new `### Changed` subsection of [Unreleased]. The same line is in README.md (under Install paths) and docs/setup.md (Step 1). The claim that a running indexer reinstalls by itself is the brief's (dec-2bv5fr's stamp check), not re-verified here.
