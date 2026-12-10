+++
id = "dec-f7833x"
kind = "decision"
title = "Tests never run a real Swift build: a bite that may install the worker gets common::no_toolchain, and a stand-in..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-2bv5fr"]
paths = ["crates/bite-mcp/tests/common/mod.rs", "crates/bite-mcp/tests/daemon.rs", "crates/bite-mcp/tests/login_item.rs", "crates/bite-mcp/tests/mcp_smoke.rs"]
tags = ["unattended", "testing", "install"]
+++

...worker is installed stamped

Taken without asking on 2026-12-09 in tsk-08hwng. Since a daemon tick installs a missing or unstamped crawl worker by running `bite install-helper --force`, which with no `BITE_HELPER_BUILT` compiles the packaged Swift sources, every test `bite` that can tick goes through `tests/common::no_toolchain(cmd)`: PATH `/usr/bin:/bin` (only the stock swift shim), `DEVELOPER_DIR` set to a folder that does not exist (the shim and `xcrun -f swift` fail at once) and `BITE_HELPER_BUILT` removed unless the test names a stand-in build. No production seam was added. A stand-in worker goes in through `common::install_worker(data, worker)`, which also writes `bin/bite-crawl.stamp` with this bite's version (`common::stamp_worker` stamps another version to make it stale), so existing daemon tests see a Ready worker and install nothing. tests/daemon.rs's `Home` drop also ends a `bite install-helper` named by `install.pid`, checked by its command line.
