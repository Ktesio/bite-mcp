+++
id = "dec-s000m5"
kind = "decision"
title = "The index_status tool's description names coverage, the indexer and the hint"
created = "2026-12-08"
links = ["implements:int-6e1r07"]
supersedes = ["qst-76yj7w"]
paths = ["crates/bite-core/src/registry.rs"]
tags = ["unattended", "ux"]
subject = "index-status-tool-description-agents"
+++

Taken without asking on 2026-12-08, while nobody could answer. The entry for `index_status` in the tool list names `coverage`, `indexer` and `hint` beside the rows and freshness it names today, so an agent reading the list knows a hint is coming and what it holds. Text only: the tool takes no parameters and its result has no schema, so nothing else changes. Over leaving it as it is: an agent reading the tool list would not be told.
