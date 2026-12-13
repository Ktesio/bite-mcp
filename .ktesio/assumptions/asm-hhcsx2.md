+++
id = "asm-hhcsx2"
kind = "assumption"
title = "A daemon killed between spawning the crawl worker and writing crawl.pid can leave an unseen crawl, and the next..."
created = "2026-12-09"
links = ["touches:int-gmrvvh"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/daemon.rs"]
confidence = 0.6
leash = 2
+++

...daemon may start a second one beside it

Made without asking on 2026-12-09, in tsk-gbs9j6 (int-gmrvvh#ac1). `spawn_crawl` (index.rs) takes `.spawn.lock` (an flock), checks the pidfile, calls `Command::spawn` with the worker in a process group of its own, then writes `crawl.pid`. A daemon SIGKILLed between the spawn and that write leaves a live worker nothing names: the kernel drops the spawn lock with the dead holder, the next daemon finds no pidfile and starts a second crawl beside it. The window is a few system calls wide and needs a kill landing inside it.

Assumed acceptable for this part, and not closed here: closing it needs the worker to hold a lock of its own (the Swift worker taking an flock, or writing its own pidfile, that every spawner checks), which is a Swift and protocol change outside this Rust-only task. A cheaper Rust-only route worth weighing later: let the child inherit the open `.spawn.lock` descriptor (no CLOEXEC on it), so the flock lives as long as the worker and a spawner that cannot take it reads "already running"; that changes what the spawn lock means for every spawner (the lazy path, bulk jobs, cancel), so it wants its own task. daemon.rs states the window in a comment at the spawn in `tick`.

Revisit when the worker's own lock is built, or before 0.6.0 ships.
