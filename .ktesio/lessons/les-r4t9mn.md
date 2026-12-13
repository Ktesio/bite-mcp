+++
id = "les-r4t9mn"
kind = "lesson"
title = "Do not copy a test's stand-in binary over itself between runs on macOS"
created = "2026-12-11"
paths = ["crates/bite-mcp/tests/login_item.rs", "crates/bite-mcp/tests/common/mod.rs"]
tags = ["testing", "macos"]
+++

What went wrong: an e2e test reinstalled the fake helper as `<data dir>/bin/bite-crawl` (common::install_worker, an in-place copy) before each doctor run; now and then the next start of that file was killed (macOS refuses a binary whose pages changed under a cached code signature), the probe "ended with an error", and the test failed for no defect. What to do instead: install the stand-in once per HOME and drive it through files in the data dir (`fake-mail-disk`, `BITE_FAKE_CRAWL`), or write a new file and rename it into place. Example: `mail_disk_worker` in tests/login_item.rs installs only when `bin/bite-crawl` is missing.
