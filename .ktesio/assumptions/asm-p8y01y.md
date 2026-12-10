+++
id = "asm-p8y01y"
kind = "assumption"
title = "The store-open classifier calls io NotFound, IndexError::Io, CreateDir, Runtime and Timeout the environment;..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-sp347e"]
paths = ["crates/bite-index/src/store.rs"]
confidence = 0.7
leash = 3
+++

...everything else the store says is corrupt

Made without asking on 2026-12-09 in tsk-03amwm. `classify_open_error` walks the error's source chain: an `io::Error` of kind PermissionDenied, ReadOnlyFilesystem, StorageFull, QuotaExceeded, WouldBlock, ResourceBusy, OutOfMemory, Interrupted, TimedOut or NotFound, or errno EPERM, EINTR, EIO, EAGAIN, ENOMEM, EACCES, EBUSY, ENFILE, EMFILE, ENOSPC, EROFS, EDQUOT, or text naming one ("os error N" or the words), makes it Environment wherever it sits. `IndexError::Io` (our own folder set-up and the runtime, including an `index.lance` that is a file or a link) and lancedb's CreateDir, Runtime and Timeout are Environment too. Everything else is Corrupt, `TableNotFound` for a listed table with no versions included. io NotFound is Environment because a manifest listed and gone is a prune beside the open, which passes. Revisit if a corrupt store is seen classified as Environment (the indexer then stays without a store, with the tick's error saying why).
