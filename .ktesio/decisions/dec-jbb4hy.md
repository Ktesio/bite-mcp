+++
id = "dec-jbb4hy"
kind = "decision"
title = "rebuilt.kept lists every index.lance.corrupt-* still in the data dir, newest first; none is ever deleted"
created = "2026-12-11"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e"]
supersedes = ["asm-whwr90"]
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
+++

Made without asking on 2026-12-09 in tsk-03amwm. dec-sp347e says the three newest moved-aside stores are kept and older ones listed in the status for a person to remove, while also saying none is deleted; the brief asked for `rebuilt.kept` with older ones as file names. Since nothing deletes them, "keep three" bounds nothing, so `kept` lists every `index.lance.corrupt-<digits>` in the data dir, newest first, names only (the older ones are in the same list). The hint names the latest one (`kept_as`, checked to be of that shape, else `index.lance.corrupt-<ms>`). `rebuilt` shows for 30 days, the hint for 7, both hidden when `at_ms` is more than one crawl interval ahead of the clock. Revisit if a separate key for stores beyond the newest three is wanted.
