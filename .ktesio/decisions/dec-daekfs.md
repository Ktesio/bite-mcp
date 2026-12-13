+++
id = "dec-daekfs"
kind = "decision"
title = "A store open failure is Corrupt only for what the store says about its own contents; everything else, unknown errors..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e"]
supersedes = ["asm-p8y01y"]
paths = ["crates/bite-index/src/store.rs"]
tags = ["unattended", "resilience", "store"]
+++

...and a newer bite's store included, is Environment

Taken on the slc-vxxn2b review (R2), 2026-12-10. `classify_open_error` defaults to Environment. Corrupt only for: `IndexError::Corrupt` (the storage library's panic on a manifest that is not one), lancedb `TableNotFound` (a listed table with no versions), lancedb `Schema` (this build's table), and a lancedb error whose text says a file is cut short ("does not have sufficient data", "invalid range"). Environment wins first wherever it shows in the chain: io kinds, an errno table (EPERM, EINTR, EIO, ENXIO, EAGAIN, ENOMEM, EACCES, EBUSY, ENODEV, ENFILE, EMFILE, ENOSPC, EROFS, ENOTCONN, ETIMEDOUT, EHOSTDOWN, ENETDOWN, EDQUOT, ESTALE, ENOLCK, macOS and Linux numbers) and their words ("stale file handle", "timed out", "i/o error" and more), and version skew words ("cannot be read by this version", "upgrade", "newer version", "not supported", "unsupported"): an older daemon about to step aside must never move a valid newer store. Over the old allow-list of environment errors with Corrupt as default: a wrong Corrupt costs the whole index, a wrong Environment only leaves the indexer without a store with the tick's error saying why.
