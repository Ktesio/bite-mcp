+++
id = "dec-3sbezm"
kind = "decision"
title = "index_exclude is read on its own through one function, bite_core::config::excluded_sources(), and fails closed on an..."
created = "2026-12-10"
links = ["implements:int-qb8863", "depends_on:dec-ksw310", "depends_on:dec-hqesxg", "depends_on:dec-0z2t2q"]
paths = ["crates/bite-core/src/config.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/dispatch.rs", "docs/configuration.md", "docs/protocol.md"]
tags = ["config", "privacy", "status"]
subject = "index exclude reader"
+++

...invalid config.toml

Review fix F3/F4 of slc-t0kfhy. `Config::load` turns any parse error into the defaults, so one bad key made the exclusion fail open. `excluded_sources() -> Exclusion { sources, unreadable }` (pure core `exclusion_from(Option<&str>)`) reads `index_exclude` from the raw toml table: an array of strings or one string, each a comma list, unknown words and `mail` ignored. config.toml present but not TOML (or present and unreadable) -> all five sources, `unreadable: true`; no file -> nothing. It is the only reader: `spawn_crawl` (`--skip-mirrors`), `bite index status` (`StatusParts.excluded` + `config_unreadable`) and `bite doctor --fix` (`mirrors_needing_permission`, `needs_full_disk_access`, `fix_panes`/`panes_to_open` drop excluded sources). `Config::excluded_sources(&self)` is removed. Status hint, placed right after the unreadable-crawl-state hint in dec-0z2t2q's order: "config.toml cannot be read, so Calendar, Reminders, Contacts, Notes and Messages are left out until it is fixed: run `bite config get`"; `bite config get` now errors with why (`Config::load_checked`). Privacy over completeness.
