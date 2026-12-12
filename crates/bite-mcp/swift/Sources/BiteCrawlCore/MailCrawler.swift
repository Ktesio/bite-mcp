// Mail crawler core: window scheduling (30d initial + 10d backfill),
// chunked OSA reads, JSONL batch staging.
//
// Runs inside the standalone `bite-crawl` process. Lifetime is fully
// detached from the helper/CLI/MCP: progress is published through a
// callback + a crawl-state.json file the Rust control plane polls.
//
// Mail transport: every read goes through MailAE's serialized NSAppleScript
// executor (raw Apple Event sending is broken on macOS 27). Message reads
// fetch one Apple Event per chunk — full `properties` records when bodies
// are wanted, an explicit 7-property bundle when they are not — bounded
// well under Mail's 120 s AppleEvent timeout.

import Foundation

public struct CrawlWindow {
    public let fromMs: Int64
    public let toMs: Int64

    public init(fromMs: Int64, toMs: Int64) {
        self.fromMs = fromMs
        self.toMs = toMs
    }
}

/// JSONL batch record — mirrors bite-index::store::Record (Rust).
public struct CrawlRecord: Codable {
    public let app: String
    public let id: String
    public var account: String?
    public var container: String?
    public var title: String?
    public var content: String?
    public var participants: String?
    public var start_ms: Int64?
    public var end_ms: Int64?
    public var updated_ms: Int64?
    public var read: Bool?
    public var flagged: Bool?
    public var junk: Bool?
    public var completed: Bool?
    public var priority: Int?
    public var props: String?
    /// `true` on a removal record: the item with this (app, account, id)
    /// left the app and its index row goes (int-20h904 ac4). Omitted when
    /// nil, so every other record encodes as before.
    public var removed: Bool?

    public init(app: String, id: String, account: String?, container: String?,
                title: String?, content: String?, participants: String?,
                start_ms: Int64?, end_ms: Int64?, updated_ms: Int64?,
                read: Bool?, flagged: Bool?, junk: Bool?, completed: Bool?,
                priority: Int?, props: String?, removed: Bool? = nil) {
        self.app = app; self.id = id; self.account = account; self.container = container
        self.title = title; self.content = content; self.participants = participants
        self.start_ms = start_ms; self.end_ms = end_ms; self.updated_ms = updated_ms
        self.read = read; self.flagged = flagged; self.junk = junk
        self.completed = completed; self.priority = priority; self.props = props
        self.removed = removed
    }

    /// A removal record: `{"app", "id", "account", "removed": true}` and
    /// nothing else.
    public static func removal(app: String, account: String?, id: String) -> CrawlRecord {
        CrawlRecord(app: app, id: id, account: account, container: nil, title: nil, content: nil,
                    participants: nil, start_ms: nil, end_ms: nil, updated_ms: nil, read: nil,
                    flagged: nil, junk: nil, completed: nil, priority: nil, props: nil, removed: true)
    }
}

/// Locked box for the not-yet-flushed batch records, so the SIGTERM handler
/// can flush a partial batch without racing the crawl thread. A failed
/// write re-appends the drained records — a transient batch-write failure
/// must not vaporize up to 50 records.
final class PendingBatch {
    private let lock = NSLock()
    private var records: [CrawlRecord] = []

    func append(_ r: CrawlRecord) {
        lock.lock(); records.append(r); lock.unlock()
    }

    func count() -> Int {
        lock.lock(); defer { lock.unlock() }
        return records.count
    }

    func drain() -> [CrawlRecord] {
        lock.lock(); defer { lock.unlock() }
        let out = records
        records = []
        return out
    }

    func refill(_ recs: [CrawlRecord]) {
        lock.lock(); records.append(contentsOf: recs); lock.unlock()
    }
}

public final class CrawlState {
    public static let shared = CrawlState()
    private let lock = NSLock()
    private var cancelled = false
    private var processed = 0
    private var found = 0
    private var window: String?
    private var flushPending: (() -> Bool)?
    private var jobStarted = false
    private var walkActive = false
    private var skippedMailboxes = 0
    private var mailboxFilterActive = false
    private var jobWatermarkMs: Int64?
    private var watermarkFromCatchUpOnly = false
    private var mailSourceValue: (source: String, reason: String?)?
    private let cancelSem = DispatchSemaphore(value: 0)

    public init() {}

    /// This job crawls ONE mailbox (`--mailbox <name>`): its `done` write
    /// must not advance the global mail watermark, or the next delta crawl
    /// would start at that stamp and skip every other mailbox's older mail.
    public func setMailboxFiltered(_ filtered: Bool) {
        lock.lock(); defer { lock.unlock() }
        mailboxFilterActive = filtered
    }

    public var isMailboxFiltered: Bool {
        lock.lock(); defer { lock.unlock() }
        return mailboxFilterActive
    }

    /// The watermark this job stamped itself (when its catch-up window
    /// completed, or its terminal `done`): every later `done` write of the
    /// job (the post-mirror one in main.swift) keeps it instead of stamping
    /// the wall clock, which may be hours past what the walk covered.
    public func setJobWatermark(_ ms: Int64?) {
        lock.lock(); defer { lock.unlock() }
        jobWatermarkMs = ms
    }

    public var jobWatermark: Int64? {
        lock.lock(); defer { lock.unlock() }
        return jobWatermarkMs
    }

    /// Set by a Mail job once it has made its plan (`startBackfill`): from
    /// then on only its completed catch-up window stamps the watermark, and
    /// a `done` of the job that stamped none keeps the file's (a skipped
    /// mailbox in the catch-up, or no mailbox walked at all) instead of
    /// taking the clock.
    public func setWatermarkFromCatchUpOnly(_ on: Bool) {
        lock.lock(); defer { lock.unlock() }
        watermarkFromCatchUpOnly = on
    }

    public var isWatermarkFromCatchUpOnly: Bool {
        lock.lock(); defer { lock.unlock() }
        return watermarkFromCatchUpOnly
    }

    /// What this pass reads Mail through (`mail_source`, `disk` or
    /// `apple_events`) and, for Apple Events, why the disk was not used
    /// (`mail_source_reason`, a token). Set by `MailCrawler.runMailPass`
    /// for a pass over all of Mail; nil leaves the file's pair as it is.
    public func setMailSource(_ source: String?, reason: String? = nil) {
        lock.lock(); defer { lock.unlock() }
        mailSourceValue = source.map { ($0, reason) }
    }

    public var mailSource: (source: String, reason: String?)? {
        lock.lock(); defer { lock.unlock() }
        return mailSourceValue
    }

    public func stop() {
        lock.lock(); defer { lock.unlock() }
        cancelled = true
    }

    public var isCancelled: Bool {
        lock.lock(); defer { lock.unlock() }
        return cancelled
    }

    public func tally(processedAdd: Int, foundAdd: Int) {
        lock.lock(); defer { lock.unlock() }
        processed += processedAdd
        found += foundAdd
    }

    public var snapshot: (processed: Int, found: Int) {
        lock.lock(); defer { lock.unlock() }
        return (processed, found)
    }

    /// Last activity label written into crawl-state's `window` field. The
    /// worker's progress callback reads this so coarse progress reports can
    /// never clobber the wait-loop's attempt/diagnostic detail.
    public func setWindow(_ w: String?) {
        lock.lock(); defer { lock.unlock() }
        window = w
    }

    public var currentWindow: String? {
        lock.lock(); defer { lock.unlock() }
        return window
    }

    /// The walk's partial-batch flusher; invoked by the SIGTERM handler so
    /// a cancel never strands up to 50 staged records. Setting a flusher
    /// also marks the walk active and arms the cancel-observed semaphore.
    public func setFlushPending(_ f: (() -> Bool)?) {
        lock.lock()
        flushPending = f
        walkActive = (f != nil)
        while cancelSem.wait(timeout: .now()) == .success {}  // drain stale signals
        lock.unlock()
    }

    public func runFlushPending() -> Bool {
        lock.lock(); let f = flushPending; lock.unlock()
        return f?() ?? true
    }

    /// Per-run skip counter — the SIGTERM handler reads this so its
    /// cancelled write preserves the run's skip total.
    public func addSkippedMailbox() {
        lock.lock(); defer { lock.unlock() }
        skippedMailboxes += 1
    }

    public var skippedSoFar: Int {
        lock.lock(); defer { lock.unlock() }
        return skippedMailboxes
    }

    /// True once a real job has written a "running" state — the SIGTERM
    /// handler must not create a phantom cancelled state file on a
    /// never-crawled install (a phantom suppresses auto-respawn).
    public var hasStarted: Bool {
        lock.lock(); defer { lock.unlock() }
        return jobStarted
    }

    func markStarted() {
        lock.lock(); defer { lock.unlock() }
        jobStarted = true
    }

    public var isWalkActive: Bool {
        lock.lock(); defer { lock.unlock() }
        return walkActive
    }

    /// Signalled by the walk when it actually observes cancellation, so the
    /// SIGTERM handler can briefly wait for in-flight loop work to stop
    /// before its final flush.
    public func signalCancelledObserved() {
        cancelSem.signal()
    }

    public func waitCancelledObserved(timeout: TimeInterval) -> Bool {
        cancelSem.wait(timeout: .now() + timeout) == .success
    }
}

public enum MailCrawler {
    /// bite data dir root (batches/ and crawl-state.json live here).
    /// Created 0700 — mail batch payloads land here, so the dir must never
    /// be listable by other local users (matches the Rust side's
    /// enforce_private_data_dir, which also fixes this retroactively).
    public static func dataDir() -> URL {
        let url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("bite", isDirectory: true)
        try? FileManager.default.createDirectory(
            at: url, withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700])
        return url
    }

    public static func stagingDir() -> URL {
        let url = dataDir().appendingPathComponent("batches", isDirectory: true)
        try? FileManager.default.createDirectory(
            at: url, withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700])
        return url
    }

    /// Tests point every state-file read/write at a scratch file so a pin
    /// never touches (or is skewed by) the real crawl-state.json.
    static var statePathOverride: URL? = nil

    public static func statePath() -> URL {
        statePathOverride ?? dataDir().appendingPathComponent("crawl-state.json")
    }

    /// Methods the index layer implements (conformance-checked by CI).
    /// Served by the Rust control plane unless noted: crawl/bulk_* run in the
    /// detached bite-crawl process; crawl_status/search/forget are local.
    public static let supportedIndexMethods = [
        "index.crawl", "index.crawl_cancel", "index.crawl_status",
        "index.bulk_mark", "index.bulk_move", "index.bulk_delete", "index.search",
        "index.forget",
    ]

    static func isTerminalState(_ state: String) -> Bool {
        state == "done" || state == "failed" || state == "cancelled" || state == "blocked"
    }

    /// Failure counter carried in crawl-state ("failures", additive
    /// contract — Rust tolerates it missing). Reads the CURRENT file so a
    /// failed job can persist existing+1 and a successful one can zero it.
    public static func existingFailureCount() -> Int {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return 0 }
        return obj["failures"] as? Int ?? 0
    }

    /// Serializes state-file writes: the SIGTERM handler and the crawl
    /// thread both call writeState, and unsynchronized remove+move could
    /// once leave NO state file behind.
    private static let stateLock = NSLock()

    /// Atomic replace: tmp → destination whether or not the destination
    /// already exists. Caller owns any serialization.
    static func atomicReplace(tmp: URL, dst: URL) -> Bool {
        let fm = FileManager.default
        do {
            if fm.fileExists(atPath: dst.path) {
                _ = try fm.replaceItemAt(dst, withItemAt: tmp)
            } else {
                try fm.moveItem(at: tmp, to: dst)
            }
            return true
        } catch {
            lastError = "atomic replace \(dst.lastPathComponent): \(error.localizedDescription)"
            return false
        }
    }

    /// Batch files are born-0600 (createFile with attributes BEFORE content
    /// lands), tmp names are unique, and the destination is replaced
    /// atomically. Returns false (with lastError) instead of swallowing
    /// failures — a lost batch must not look like a successful crawl.
    @discardableResult
    public static func writeBatch(staging: URL, jobID: String, seq: Int, records: [CrawlRecord]) -> Bool {
        var lines = ""
        for r in records {
            if let data = try? JSONEncoder().encode(r), let line = String(data: data, encoding: .utf8) {
                lines += line + "\n"
            }
        }
        guard let data = lines.data(using: .utf8) else {
            lastError = "batch encode failed"
            return false
        }
        let path = staging.appendingPathComponent("\(jobID)-\(seq).jsonl")
        let tmp = staging.appendingPathComponent("\(jobID)-\(seq).\(ProcessInfo.processInfo.globallyUniqueString).tmp")
        guard FileManager.default.createFile(atPath: tmp.path, contents: data,
                                             attributes: [.posixPermissions: 0o600]) else {
            lastError = "cannot create batch tmp \(tmp.lastPathComponent)"
            return false
        }
        return atomicReplace(tmp: tmp, dst: path)
    }

    /// Skipped-mailbox counter carried in crawl-state ("skipped",
    /// additive contract — Rust tolerates it missing; for operators).
    public static func existingSkippedCount() -> Int {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return 0 }
        return obj["skipped"] as? Int ?? 0
    }

    /// The `reason` and `probe` tokens the state file holds when it says
    /// `blocked`, nil for any other state.
    static func existingBlock() -> (reason: String?, probe: String?) {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              obj["state"] as? String == "blocked" else { return (nil, nil) }
        // re-checked against the vocabulary and the token shape: the file
        // may have been edited or written by a worker of another build, and
        // an echo must not reassert what the worker itself never wrote
        let reason = (obj["reason"] as? String).flatMap { AccessReason(rawValue: $0)?.rawValue }
        let probe = (obj["probe"] as? String).flatMap { AccessProbe.isToken($0) ? $0 : nil }
        return (reason, probe)
    }

    /// The `mail_disk` token the state file holds and its `mail_disk_at_ms`
    /// stamp (nil when absent or not a non-negative integer); nil when it
    /// holds no token or one outside the vocabulary (a file edited, or
    /// written by another build), and then no stamp is kept either.
    static func existingMailDisk() -> (state: MailDiskState, atMs: Int64?)? {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let state = (obj["mail_disk"] as? String).flatMap(MailDiskState.init(rawValue:)) else { return nil }
        var at: Int64?
        if let number = obj["mail_disk_at_ms"] as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID(),
           let whole = Int64(exactly: number.doubleValue), whole >= 0 {
            at = whole
        }
        return (state, at)
    }

    /// The `mail_source` the state file holds (`disk` or `apple_events`)
    /// and its `mail_source_reason` token (a `MailDiskCrawlStop` token, nil
    /// when absent or outside the vocabulary); nil when it holds no source
    /// or one outside the two, and then no reason is kept either.
    static func existingMailSource() -> (source: String, reason: String?)? {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let source = obj["mail_source"] as? String,
              source == mailSourceDisk || source == mailSourceAppleEvents else { return nil }
        let reason = (obj["mail_source_reason"] as? String).flatMap { MailDiskCrawlStop(rawValue: $0)?.token }
        return (source, source == mailSourceAppleEvents ? reason : nil)
    }

    /// `reason` and `probe` (additive keys, dec-39q2g1) are written only
    /// when given: they describe this one write, so a later `running` or
    /// `done` carries none. The one exception is a `blocked` write that
    /// names neither, the progress echo of a block, which keeps the tokens
    /// the block wrote.
    ///
    /// `watermarkMs` stamps `mail_completed_at` with that time (the job's
    /// catch-up window completed, dec-0s3jhm) and `backfill` writes the
    /// backfill cursor; both are ignored for a bulk job and a crawl filtered
    /// to one mailbox (each covers a slice of the mail), and every write that
    /// does not give them keeps what the file holds. `skips` (the retry cap's
    /// count and the crossed windows, dec-pr2064) is written and kept the
    /// same way.
    public static func writeState(jobID: String, state: String, processed: Int, found: Int,
                                  window: String?, failures: Int? = nil, skipped: Int? = nil,
                                  reason: String? = nil, probe: String? = nil,
                                  watermarkMs: Int64? = nil, backfill: BackfillCursor? = nil,
                                  skips: BackfillSkips? = nil) {
        // once cancellation is armed ONLY the terminal cancelled state may
        // be written: heartbeats must not clobber it, and a post-cancel
        // failure write must not undo a user cancel (auto-respawn treats
        // failed as retry-now, which would override user intent)
        if CrawlState.shared.isCancelled && state != "cancelled" { return }
        if state == "running" { CrawlState.shared.markStarted() }
        CrawlState.shared.setWindow(window)
        // Read, modify and replace under ONE lock: the keys this write keeps
        // (the watermark, the backfill cursor, the counters, the block) are
        // read from the file it replaces, so a writer that read them before
        // another one moved them must not write the older values back.
        // Within this process that is the crawl thread, the progress echo,
        // the post-mirror writes of main.swift and the SIGTERM handler. Two
        // processes never write the file at once: the indexer starts one
        // worker at a time (its spawn lock and live-crawler check), and a
        // bulk job or a crawl filtered to one mailbox never sets the
        // watermark or the cursor, it only copies what the file holds.
        stateLock.lock()
        defer { stateLock.unlock() }
        // re-check under the lock: cancellation may have been armed (and
        // its terminal state written) while this call waited on the lock
        if CrawlState.shared.isCancelled && state != "cancelled" { return }
        var dict: [String: Any] = [
            "job_id": jobID,
            "state": state,
            "processed": processed,
            "found": found,
            "window": window ?? NSNull(),
            "updated_at": ISO8601DateFormatter().string(from: Date()),
        ]
        // counters: explicit override at terminal writes
        // (failed → existing+1, done → 0); everything else preserves
        dict["failures"] = failures ?? existingFailureCount()
        dict["skipped"] = skipped ?? existingSkippedCount()
        // Mail watermark: only a genuinely done MAIL crawl stamps it — a
        // partial (failed/cancelled) crawl must never advance the delta
        // baseline, and neither may a completed bulk mark/move/delete job
        // (bulk workers share this writer and use "bulk-*" job ids). Neither
        // may a crawl filtered to one mailbox: it covered a slice of the
        // mail, so the watermark keeps describing the last COMPLETE crawl
        // and the next delta still starts from there (otherwise mail that
        // arrived in the other mailboxes since that crawl is never
        // crawled). Preserved as-is on every other write (incl. the
        // post-mirror failed write, which reports a different failure).
        // A crawl stamps it itself as soon as its catch-up window (the delta
        // or the lead) completes, with the time its plan was made: from
        // then on the index is caught up to that moment whatever happens to
        // the backfill windows after it (dec-0s3jhm). A `done` write keeps
        // that stamp. A Mail job (`runJob`) whose catch-up window did not
        // complete (a skipped mailbox, no mailbox walked at all) stamped
        // nothing and withholds the watermark: its `done` writes keep the
        // file's. Only a `done` of a job that never began a Mail plan takes
        // the clock.
        let coversAllMail = !jobID.hasPrefix("bulk-") && !CrawlState.shared.isMailboxFiltered
        if coversAllMail, let stamp = watermarkMs {
            dict["mail_completed_at"] = stamp
            CrawlState.shared.setJobWatermark(stamp)
        } else if state == "done" && coversAllMail, let stamp = CrawlState.shared.jobWatermark {
            dict["mail_completed_at"] = stamp
        } else if state == "done" && coversAllMail && !CrawlState.shared.isWatermarkFromCatchUpOnly {
            dict["mail_completed_at"] = Int64(Date().timeIntervalSince1970 * 1000)
        } else {
            dict["mail_completed_at"] = existingMailCompletedAtMs() ?? NSNull()
        }
        // The backfill cursor (`backfill_edge_ms`, `backfill_complete`):
        // written by the crawl that moves it, kept by every other write like
        // the watermark (a heartbeat, a cancel, a bulk job, a filtered crawl).
        // A kept edge the file holds but this worker cannot read is kept as
        // the restart `existingBackfillCursor` reads it as.
        let cursor = (coversAllMail ? backfill : nil) ?? existingBackfillCursor()
        if let edge = cursor.edgeMs { dict["backfill_edge_ms"] = edge }
        if cursor.edgeMs != nil || cursor.complete { dict["backfill_complete"] = cursor.complete }
        // The retry cap (`backfill_skip_count`, `backfill_skip_edge_ms`,
        // `backfill_gaps`, dec-pr2064): moved only with the cursor, by the
        // crawl that moves it, and kept by every other write. A cleared
        // count and an empty gap list are written as absent keys.
        let skipState = (coversAllMail ? skips : nil) ?? existingBackfillSkips()
        if skipState.count > 0, let skipEdge = skipState.edgeMs {
            dict["backfill_skip_count"] = skipState.count
            dict["backfill_skip_edge_ms"] = skipEdge
        }
        if !skipState.gaps.isEmpty {
            dict["backfill_gaps"] = skipState.gaps.map { ["from_ms": $0.fromMs, "to_ms": $0.toMs] }
        }
        // How the mirrors of the pass went (see MirrorLog): every write
        // carries the record, so it survives the heartbeats written while
        // the Mail walk runs and the terminal writes after it. A job that
        // began no pass (a bulk job) carries the record it found, as it was.
        if let mirrors = MirrorLog.shared.current() {
            dict["mirrors"] = mirrors
        }
        // What the crawl pass saw of Mail's database on disk (`mail_disk`,
        // MailDiskLog) and when (`mail_disk_at_ms`): set once at the start
        // of the pass, then kept like the cursor; a bulk job or a filtered
        // crawl copies the file's pair as it is.
        if let disk = (coversAllMail ? MailDiskLog.shared.stamped() : nil) ?? existingMailDisk() {
            dict["mail_disk"] = disk.state.rawValue
            if let at = disk.atMs { dict["mail_disk_at_ms"] = at }
        }
        // What the pass read Mail through (`mail_source`, int-20h904) and,
        // on Apple Events, why not the disk (`mail_source_reason`): set by
        // `runMailPass` for a pass over all of Mail, then kept like the
        // cursor; a bulk job or a filtered crawl copies the file's pair.
        // Absent in a file no such pass wrote (unknown).
        if let source = (coversAllMail ? CrawlState.shared.mailSource : nil) ?? existingMailSource() {
            dict["mail_source"] = source.source
            if let why = source.reason { dict["mail_source_reason"] = why }
        }
        var block = (reason: reason, probe: probe)
        if state == "blocked" && reason == nil && probe == nil {
            block = existingBlock()
        }
        if let r = block.reason { dict["reason"] = r }
        if let p = block.probe { dict["probe"] = p }
        guard let data = try? JSONSerialization.data(withJSONObject: dict, options: [.prettyPrinted]) else { return }
        let path = statePath()
        let tmp = path.appendingPathExtension("\(ProcessInfo.processInfo.globallyUniqueString).tmp")
        guard FileManager.default.createFile(atPath: tmp.path, contents: data,
                                             attributes: [.posixPermissions: 0o600]) else { return }
        _ = atomicReplace(tmp: tmp, dst: path)
    }

    /// Remove stale *.tmp droppings from a previous crashed run — but only
    /// ones older than 10 minutes, so a concurrent worker's live tmp file
    /// is never deleted underneath it.
    public static func sweepStaleTmp(at staging: URL) {
        let fm = FileManager.default
        guard let items = try? fm.contentsOfDirectory(at: staging, includingPropertiesForKeys: nil) else { return }
        for f in items where f.lastPathComponent.hasSuffix(".tmp") {
            if let attrs = try? fm.attributesOfItem(atPath: f.path),
               let mtime = attrs[.modificationDate] as? Date,
               Date().timeIntervalSince(mtime) < 600 {
                continue
            }
            try? fm.removeItem(at: f)
        }
    }

    /// The 365-day horizon every full crawl covers.
    public static let fullCrawlHorizonDays: Int = 365
    /// The full plan's newest window (matching the historic schedule).
    public static let fullCrawlLeadWindowDays: Int = 30
    /// The full plan's backfill window width.
    public static let fullCrawlBackfillWindowDays: Int = 10
    /// How old the last completed crawl may be for a delta to be honored —
    /// older than this and the mail older than the delta windows may have
    /// drifted too (mail moves between mailboxes, server-side deletes), so
    /// the catch-up is a lead window (30 days, or back to the watermark when
    /// that is older) to re-establish coverage.
    public static let deltaCrawlMaxAgeDays: Int = 7
    /// Overlap margin added in front of the since-last-run edge so mail
    /// delivered while the previous crawl ran (or between its last window
    /// walk and its terminal state write) is still re-read. Re-reads are
    /// free: ingest upserts by (app, account, id), never duplicates.
    public static let deltaCrawlOverlapDays: Int = 2

    /// A window in the crawl plan, plus WHY it is there — the state-file
    /// label distinguishes a delta refresh from a backfill window so
    /// operators can tell incremental runs from full ones at a glance.
    public struct PlannedWindow {
        public let window: CrawlWindow
        public let kind: String  // "delta" | "lead" | "backfill"
        public init(window: CrawlWindow, kind: String) {
            self.window = window
            self.kind = kind
        }
    }

    /// How far back the index reaches (dec-0s3jhm): `backfill_edge_ms` and
    /// `backfill_complete` in crawl-state.json. `edgeMs` is the oldest
    /// `fromMs` covered by an unbroken run of completed windows from the
    /// watermark down; `complete` says it has reached the 365-day horizon.
    /// A state with a watermark and no cursor at all was left by a worker
    /// that predates the cursor, whose only `done` came at the end of a
    /// whole 35-window plan: it reads as complete.
    public struct BackfillCursor: Equatable {
        public var edgeMs: Int64?
        public var complete: Bool
        public init(edgeMs: Int64?, complete: Bool) {
            self.edgeMs = edgeMs
            self.complete = complete
        }
    }

    /// A backfill window crossed by the retry cap (dec-pr2064): the Mail of
    /// the mailbox that could not be read in it is not indexed (the other
    /// mailboxes of it were walked). Only its span: no mailbox or account
    /// name.
    public struct BackfillGap: Equatable {
        public var fromMs: Int64
        public var toMs: Int64
        public init(fromMs: Int64, toMs: Int64) {
            self.fromMs = fromMs
            self.toMs = toMs
        }
    }

    /// The retry cap's state in crawl-state.json (dec-pr2064), additive keys
    /// kept beside the cursor: `backfill_skip_count` crawls in a row have
    /// ended the backfill window at `backfill_skip_edge_ms` with a mailbox
    /// skipped, and `backfill_gaps` lists the windows crossed for it, oldest
    /// first, at most `maxGaps`.
    public struct BackfillSkips: Equatable {
        /// The most gaps kept: more than the backfill windows of the longest
        /// plan (37: 10-day windows from a delta's bottom, two days below
        /// now, down to the 365-day horizon), so a crossing never drops a
        /// gap of the same pass. `MAX_BACKFILL_GAPS` in daemon.rs is the
        /// reader's bound and a Rust fence test keeps the two equal.
        public static let maxGaps = 40

        public var count: Int
        public var edgeMs: Int64?
        public var gaps: [BackfillGap]
        public init(count: Int = 0, edgeMs: Int64? = nil, gaps: [BackfillGap] = []) {
            self.count = count
            self.edgeMs = edgeMs
            self.gaps = gaps
        }

        /// Append a crossed window, dropping the oldest past `maxGaps`.
        mutating func appendGap(_ gap: BackfillGap) {
            gaps.append(gap)
            if gaps.count > Self.maxGaps { gaps.removeFirst(gaps.count - Self.maxGaps) }
        }

        /// Forget the count (a clean window, or a crossing).
        mutating func clearCount() {
            count = 0
            edgeMs = nil
        }
    }

    static let dayMs: Int64 = 86_400_000

    public static func horizonMs(nowMs: Int64) -> Int64 {
        nowMs - Int64(fullCrawlHorizonDays) * dayMs
    }

    /// A watermark the plan may build on: present and not in the future
    /// (clock skew must not fabricate a negative window).
    static func usableWatermark(nowMs: Int64, _ ms: Int64?) -> Int64? {
        guard let ms, ms <= nowMs else { return nil }
        return ms
    }

    /// The cursor a crawl starts from, the one `crawlPlan` plans with.
    /// `forceFull`, and a missing (or future) watermark, start over: the
    /// edge at `nowMs` (nothing covered yet) and not complete, written by
    /// the job before its first window. Without a watermark the index may
    /// be empty (`index_wipe`, a rebuilt store), so an edge left in the
    /// file cannot be trusted. Otherwise the cursor in the file, a legacy
    /// one (no edge) read as complete.
    public static func backfillStart(nowMs: Int64, lastCompletedAtMs: Int64?, forceFull: Bool,
                                     existing: BackfillCursor) -> BackfillCursor {
        guard !forceFull, usableWatermark(nowMs: nowMs, lastCompletedAtMs) != nil else {
            return BackfillCursor(edgeMs: nowMs, complete: false)
        }
        guard existing.edgeMs != nil else { return BackfillCursor(edgeMs: nil, complete: true) }
        return existing
    }

    /// The retry cap's state a crawl starts from: cleared whenever the
    /// cursor starts over (`forceFull`, no usable watermark), since every
    /// window, a crossed one included, is walked again; otherwise the file's.
    public static func backfillSkipsStart(nowMs: Int64, lastCompletedAtMs: Int64?, forceFull: Bool,
                                          existing: BackfillSkips) -> BackfillSkips {
        guard !forceFull, usableWatermark(nowMs: nowMs, lastCompletedAtMs) != nil else { return BackfillSkips() }
        return existing
    }

    /// Build the crawl plan (pure). Every plan starts with ONE catch-up
    /// window ending now, then backfill windows of
    /// `fullCrawlBackfillWindowDays` from the backfill edge down to the
    /// 365-day horizon (the oldest clamped to it):
    ///
    /// - `forceFull`, or no usable watermark: the lead window (30 days, or
    ///   `windowDays` when positive) and the backfill from its bottom: 35
    ///   windows, the historic full schedule.
    /// - a watermark within `deltaCrawlMaxAgeDays`: a delta from the
    ///   watermark less `deltaCrawlOverlapDays` to now (clamped to the
    ///   horizon) — the difference between minutes of Apple Events and a
    ///   full-day crawl.
    /// - an older watermark: a lead window, as before, reaching back to the
    ///   watermark less the overlap when that is older than the lead, so no
    ///   hole is ever left between the watermark and now; the edge stays.
    ///
    /// then, unless the backfill is complete (or the edge is at or past
    /// the horizon), the backfill resumes from the edge (or from the
    /// catch-up's bottom when that is older), so a crawl stopped in window
    /// 20 is followed by one that walks window 20 onwards, not window 1.
    public static func crawlPlan(nowMs: Int64, lastCompletedAtMs: Int64?, forceFull: Bool,
                                 windowDays: Int, backfillEdgeMs: Int64? = nil,
                                 backfillComplete: Bool = false) -> [PlannedWindow] {
        let day = dayMs
        let horizon = horizonMs(nowMs: nowMs)
        let lead = windowDays > 0 ? Int64(windowDays) : Int64(fullCrawlLeadWindowDays)
        let overlap = Int64(deltaCrawlOverlapDays) * day
        func backfill(from top: Int64) -> [PlannedWindow] {
            var out: [PlannedWindow] = []
            var edge = top
            let width = Int64(fullCrawlBackfillWindowDays) * day
            while edge > horizon {
                out.append(PlannedWindow(window: CrawlWindow(fromMs: max(edge - width, horizon), toMs: edge),
                                         kind: "backfill"))
                edge -= width
            }
            return out
        }
        let cursor = backfillStart(nowMs: nowMs, lastCompletedAtMs: lastCompletedAtMs, forceFull: forceFull,
                                   existing: BackfillCursor(edgeMs: backfillEdgeMs, complete: backfillComplete))
        let catchUp: PlannedWindow
        if !forceFull, let watermark = usableWatermark(nowMs: nowMs, lastCompletedAtMs) {
            if nowMs - watermark <= Int64(deltaCrawlMaxAgeDays) * day {
                catchUp = PlannedWindow(window: CrawlWindow(fromMs: max(watermark - overlap, horizon), toMs: nowMs),
                                        kind: "delta")
            } else {
                let from = max(min(nowMs - lead * day, watermark - overlap), horizon)
                catchUp = PlannedWindow(window: CrawlWindow(fromMs: from, toMs: nowMs), kind: "lead")
            }
        } else {
            catchUp = PlannedWindow(window: CrawlWindow(fromMs: nowMs - lead * day, toMs: nowMs), kind: "lead")
        }
        guard !cursor.complete, let edge = cursor.edgeMs else { return [catchUp] }
        return [catchUp] + backfill(from: min(edge, catchUp.window.fromMs))
    }

    /// The window loop's bookkeeping (pure, so a multi-window run is
    /// testable without Mail). Fed each window that ENDED COMPLETE, in plan
    /// order: every target mailbox walked, none skipped, no transport error,
    /// no cancel. A window that did not complete is simply not reported: a
    /// transport error or a cancel ends the job with the cursor where it
    /// was, and a skipped mailbox leaves the edge uncrossed, so the windows
    /// after it in this job (whose `toMs` lies below the edge) cannot move
    /// it either: the next crawl resumes at the skipped window.
    ///
    /// The retry cap (dec-pr2064): the backfill window AT the edge that ends
    /// with a mailbox skipped counts one crawl in `skips` (once per crawl,
    /// however many mailboxes were skipped in it); the count restarts at 1
    /// when the edge is another one. At `skipCap` crawls in a row the window
    /// is crossed: the edge moves as for a complete window, the window joins
    /// `skips.gaps` and the count is cleared. A window that moves the edge
    /// clean clears the count too. The catch-up window (delta, lead) is not
    /// subject to the cap: its skipped mailbox keeps the watermark
    /// (dec-js2tcd), and the next crawl's catch-up reaches it again.
    ///
    /// Only a window in which at least one mailbox was walked counts
    /// (int-qb8863#ac1): a window where every mailbox was skipped is Mail
    /// busy or down, not a mailbox it cannot read, so it neither counts nor
    /// clears the count; it ends the crawl's backfill as any skipped window
    /// does, the edge kept for the next crawl.
    public struct BackfillProgress {
        /// Crawls in a row that end the window at one edge skipped before it
        /// is crossed. `BACKFILL_SKIP_CAP` in daemon.rs is the same number,
        /// kept equal by a Rust fence test.
        public static let skipCap = 3

        public let nowMs: Int64
        public let horizonMs: Int64
        public private(set) var cursor: BackfillCursor
        /// Set once the catch-up window completed: the plan's `nowMs`.
        public private(set) var watermarkMs: Int64?
        /// The retry cap's count and the crossed windows.
        public private(set) var skips: BackfillSkips
        /// The edge this crawl has already counted a skip at.
        private var countedEdgeMs: Int64?

        public init(nowMs: Int64, start: BackfillCursor, skips: BackfillSkips = BackfillSkips()) {
            self.nowMs = nowMs
            self.horizonMs = MailCrawler.horizonMs(nowMs: nowMs)
            self.cursor = start
            self.skips = skips
        }

        /// Record how a window ended: `walked` target mailboxes walked to
        /// the end of their walk, `skipped` of them skipped. The window is
        /// complete only when at least one mailbox was walked and none was
        /// skipped: a crawl with no target at all (no mailbox listed, a
        /// `--mailbox` filter that matched none) covered nothing, so neither
        /// the watermark nor the edge may move for it. A skipped backfill
        /// window at the edge goes to the retry cap, but only when at least
        /// one of its mailboxes was walked: with every mailbox skipped Mail
        /// stalled, and the window moves nothing, the count included
        /// (int-qb8863#ac1). True when the watermark, the cursor or the
        /// cap's state moved.
        @discardableResult
        public mutating func windowEnded(_ planned: PlannedWindow, walked: Int, skipped: Int) -> Bool {
            guard walked > 0 else { return false }
            if skipped > 0 { return windowSkipped(planned) }
            return windowCompleted(planned)
        }

        /// A window ended with a mailbox skipped: only the backfill window
        /// that would move the edge counts, once per crawl; at `skipCap` it
        /// is crossed and recorded as a gap.
        mutating func windowSkipped(_ planned: PlannedWindow) -> Bool {
            guard planned.kind == "backfill", !cursor.complete, let edge = cursor.edgeMs,
                  planned.window.toMs >= edge, planned.window.fromMs < edge,
                  countedEdgeMs != edge else { return false }
            countedEdgeMs = edge
            if skips.edgeMs == edge {
                skips.count += 1
            } else {
                skips.count = 1
                skips.edgeMs = edge
            }
            if skips.count >= Self.skipCap {
                skips.appendGap(BackfillGap(fromMs: planned.window.fromMs, toMs: planned.window.toMs))
                // crossed as if complete: the edge moves and the count clears
                _ = windowCompleted(planned)
                skips.clearCount()
            }
            return true
        }

        /// Record a completed window; true when the watermark or the
        /// cursor moved (the caller writes the state).
        @discardableResult
        public mutating func windowCompleted(_ planned: PlannedWindow) -> Bool {
            var moved = false
            if planned.kind != "backfill" && watermarkMs == nil {
                watermarkMs = nowMs
                moved = true
            }
            // contiguous with what is covered: only then may the edge move
            if !cursor.complete, let edge = cursor.edgeMs, planned.window.toMs >= edge {
                let next = min(edge, planned.window.fromMs)
                let complete = next <= horizonMs
                if next != edge || complete {
                    cursor = BackfillCursor(edgeMs: next, complete: complete)
                    // the window at the edge completed: its skip count is over
                    skips.clearCount()
                    moved = true
                }
            }
            return moved
        }
    }

    /// The backfill cursor carried in crawl-state.json (additive keys). An
    /// absent or unreadable file, and a file with no `backfill_edge_ms` key,
    /// read as no edge (with a watermark, the legacy complete state). A key
    /// that is present but not a non-negative integer (null, a string, a
    /// negative or fractional number, a boolean) is NOT complete: it reads
    /// as a cursor restarted at `nowMs`, so the plan walks the backfill from
    /// under its catch-up window down to the horizon, as a first full crawl
    /// with a watermark does, and the Rust status (which reads such a key as
    /// pending) agrees that it is not complete. `backfill_complete` counts
    /// only as a JSON `true`.
    public static func existingBackfillCursor(nowMs: Int64? = nil) -> BackfillCursor {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else {
            return BackfillCursor(edgeMs: nil, complete: false)
        }
        return backfillCursor(in: obj, nowMs: nowMs ?? Int64(Date().timeIntervalSince1970 * 1000))
    }

    /// `existingBackfillCursor` over a parsed state object (pure).
    static func backfillCursor(in obj: [String: Any], nowMs: Int64) -> BackfillCursor {
        guard let raw = obj["backfill_edge_ms"] else { return BackfillCursor(edgeMs: nil, complete: false) }
        guard let edge = jsonNonNegativeInteger(raw) else { return BackfillCursor(edgeMs: nowMs, complete: false) }
        return BackfillCursor(edgeMs: edge, complete: jsonTrue(obj["backfill_complete"]))
    }

    /// The retry cap's state carried in crawl-state.json (additive keys,
    /// dec-pr2064). An absent or unreadable file reads as none.
    public static func existingBackfillSkips() -> BackfillSkips {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else {
            return BackfillSkips()
        }
        return backfillSkips(in: obj)
    }

    /// `existingBackfillSkips` over a parsed state object (pure). A count
    /// is read only with a readable edge (both non-negative integers, the
    /// count above 0), else as none; a gap only with both bounds readable
    /// and in order, the newest `BackfillSkips.maxGaps` kept.
    static func backfillSkips(in obj: [String: Any]) -> BackfillSkips {
        var skips = BackfillSkips()
        if let raw = obj["backfill_skip_count"], let count = jsonNonNegativeInteger(raw), count > 0,
           let rawEdge = obj["backfill_skip_edge_ms"], let edge = jsonNonNegativeInteger(rawEdge) {
            skips.count = Int(clamping: count)
            skips.edgeMs = edge
        }
        if let list = obj["backfill_gaps"] as? [Any] {
            for item in list {
                guard let gap = item as? [String: Any],
                      let rawFrom = gap["from_ms"], let from = jsonNonNegativeInteger(rawFrom),
                      let rawTo = gap["to_ms"], let to = jsonNonNegativeInteger(rawTo),
                      from <= to else { continue }
                skips.appendGap(BackfillGap(fromMs: from, toMs: to))
            }
        }
        return skips
    }

    /// A JSON number that is a non-negative integer that fits Int64, the
    /// values Rust's `as_u64` accepts; nil for anything else (a boolean, a
    /// fractional or negative number, a string, null).
    static func jsonNonNegativeInteger(_ raw: Any) -> Int64? {
        guard let n = raw as? NSNumber, CFGetTypeID(n) != CFBooleanGetTypeID() else { return nil }
        switch String(cString: n.objCType) {
        case "c", "s", "i", "l", "q":
            let v = n.int64Value
            return v >= 0 ? v : nil
        case "C", "S", "I", "L", "Q":
            let v = n.uint64Value
            return v <= UInt64(Int64.max) ? Int64(v) : nil
        default:
            return nil  // "d", "f": JSON written with a fraction or exponent
        }
    }

    /// A JSON `true` (not the number 1, which Rust's `as_bool` refuses).
    static func jsonTrue(_ raw: Any?) -> Bool {
        guard let n = raw as? NSNumber, CFGetTypeID(n) == CFBooleanGetTypeID() else { return false }
        return n.boolValue
    }

    /// The `mail_completed_at` watermark carried in crawl-state.json
    /// (additive contract — absent/null/malformed means "never completed",
    /// same tolerance as the `failures` counter). Only a `done` crawl may
    /// set it, and only the crawl process itself writes it.
    public static func existingMailCompletedAtMs() -> Int64? {
        guard let data = try? Data(contentsOf: statePath()),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let v = obj["mail_completed_at"] as? Int64 else { return nil }
        return v >= 0 ? v : nil
    }

    public static func runJob(jobID: String, windowDays: Int, storeBody: Bool, mailboxFilter: String?,
                              forceFull: Bool,
                              seq: SeqCounter, progress: @escaping (String, Int, Int) -> Void) -> String {
        let state = CrawlState.shared
        // every `done` write of this job — the terminal write, the progress
        // echo and the post-mirror writes alike — goes through writeState,
        // so the scope lives on the shared state rather than a parameter
        state.setMailboxFiltered(mailboxFilter != nil)
        state.setJobWatermark(nil)
        // access first, before any script: a script against a Mail that
        // has not been asked would raise the automation dialog
        let accounts: [String]
        switch awaitMailAccess(jobID: jobID, progress: progress) {
        case .accounts(let list): accounts = list
        case .stopped(let terminal): return terminal
        }

        let now = Int64(Date().timeIntervalSince1970 * 1000)
        let started = startBackfill(jobID: jobID, nowMs: now, forceFull: forceFull, windowDays: windowDays)
        let plan = started.plan
        var backfill = started.progress

        var targets: [(account: String, index: Int, name: String)] = []
        var anyListSucceeded = false
        for acct in accounts {
            guard let boxes = MailAE.mailboxList(account: acct) else { continue }
            anyListSucceeded = true
            for (idx, boxName) in boxes.enumerated() {
                if let filter = mailboxFilter,
                   boxName.caseInsensitiveCompare(filter) != .orderedSame { continue }
                targets.append((account: acct, index: idx + 1, name: boxName))
            }
        }
        guard anyListSucceeded else {
            let diag = transportDiagnostic("unknown error")
            writeState(jobID: jobID, state: "failed", processed: 0, found: 0,
                       window: "cannot list mailboxes — \(diag)", failures: existingFailureCount() + 1)
            progress("failed", 0, 0)
            return "failed"
        }

        let staging = stagingDir()
        sweepStaleTmp(at: staging)

        var processed = 0
        var found = 0
        var skippedMailboxes = 0
        // Mailboxes whose counts have timed out: later windows skip the
        // count attempts and go straight to blind pagination (memoized per
        // job — 2×360 s of failed counting per window adds up to hours).
        var blindMailboxes = Set<String>()
        let windowLabel = { (p: PlannedWindow) -> String in
            p.kind == "delta"
                ? "delta since \(p.window.fromMs) (since last completed crawl)"
                : "\(p.window.fromMs)-\(p.window.toMs)"
        }

        for planned in plan {
            let window = planned.window
            var walked = 0
            var windowSkips = 0
            for t in targets {
                if state.isCancelled { break }
                let label = windowLabel(planned)
                writeState(jobID: jobID, state: "running", processed: processed, found: found, window: label)
                progress("running", processed, found)
                let r = crawlMailbox(jobID: jobID, account: t.account, mailboxAt: t.index, mailbox: t.name,
                                     window: window, includeContent: storeBody,
                                     staging: staging, seq: seq, blindMailboxes: &blindMailboxes,
                                     progress: progress)
                if let err = r.transportError {
                    // a transport failure is a failed JOB, not a skipped
                    // mailbox — silently walking on would report done with
                    // holes in the index
                    jobFailed(jobID: jobID, processed: processed + r.scanned, found: found + r.indexed,
                              error: err, newSkips: skippedMailboxes)
                    progress("failed", processed + r.scanned, found + r.indexed)
                    return "failed"
                }
                processed += r.scanned
                found += r.indexed
                CrawlState.shared.tally(processedAdd: r.scanned, foundAdd: r.indexed)
                if let skip = r.skipReason {
                    // per-mailbox SKIP, not a job failure: the diagnostic
                    // lands in the state window label and the walk moves on
                    skippedMailboxes += 1
                    windowSkips += 1
                    CrawlState.shared.addSkippedMailbox()
                    writeState(jobID: jobID, state: "running", processed: processed, found: found, window: skip)
                    progress("running", processed, found)
                    continue
                }
                // walked to the end of its walk: the window's date edge, the
                // mailbox's end, or its 20,000-message cap (see crawlMailbox)
                walked += 1
                progress("running", processed, found)
            }
            if state.isCancelled { break }
            windowEnded(planned, walked: walked, skipped: windowSkips, backfill: &backfill, jobID: jobID,
                        processed: processed, found: found, label: windowLabel(planned))
        }

        let finalState = jobEnded(jobID: jobID, cancelled: state.isCancelled, processed: processed, found: found,
                                  newSkips: skippedMailboxes, backfill: backfill)
        progress(finalState, processed, found)
        return finalState
    }

    // ── runJob's bookkeeping steps (dec-0s3jhm) ──
    //
    // `runJob` calls these and so do the tests, so the plan, the window
    // bookkeeping and the state writes they drive are the real wiring; what
    // only `runJob` does is listing the targets, walking each mailbox
    // (`crawlMailbox`), counting a window's walked and skipped mailboxes,
    // and the cancel.

    /// Begin a Mail job's plan: read the watermark and the cursor, make the
    /// plan and the cursor it starts from, and write a reset cursor (`--full`,
    /// no watermark) or a legacy state's implied
    /// `backfill_complete` before the first window. From here on the job's
    /// `done` writes stamp only what its catch-up window covered.
    static func startBackfill(jobID: String, nowMs: Int64, forceFull: Bool, windowDays: Int)
        -> (plan: [PlannedWindow], progress: BackfillProgress) {
        CrawlState.shared.setJobWatermark(nil)
        CrawlState.shared.setWatermarkFromCatchUpOnly(true)
        let watermark = existingMailCompletedAtMs()
        let fileCursor = existingBackfillCursor(nowMs: nowMs)
        let fileSkips = existingBackfillSkips()
        let plan = crawlPlan(nowMs: nowMs, lastCompletedAtMs: watermark, forceFull: forceFull,
                             windowDays: windowDays, backfillEdgeMs: fileCursor.edgeMs,
                             backfillComplete: fileCursor.complete)
        let progress = BackfillProgress(
            nowMs: nowMs,
            start: backfillStart(nowMs: nowMs, lastCompletedAtMs: watermark, forceFull: forceFull,
                                 existing: fileCursor),
            skips: backfillSkipsStart(nowMs: nowMs, lastCompletedAtMs: watermark, forceFull: forceFull,
                                      existing: fileSkips))
        if progress.cursor != fileCursor || progress.skips != fileSkips {
            writeState(jobID: jobID, state: "running", processed: 0, found: 0, window: nil,
                       backfill: progress.cursor, skips: progress.skips)
        }
        return (plan, progress)
    }

    /// One window of the plan ended (not cancelled, no transport error):
    /// `walked` of its target mailboxes were walked, `skipped` were skipped.
    /// A window with a skipped mailbox, or none walked, moves nothing: the
    /// catch-up's watermark stays where it was (the file's), and the edge
    /// stays uncrossed for the next crawl, until the retry cap crosses it
    /// (dec-pr2064). Writes the state when the watermark, the cursor or the
    /// cap's count moved; true when it wrote.
    @discardableResult
    static func windowEnded(_ planned: PlannedWindow, walked: Int, skipped: Int,
                            backfill: inout BackfillProgress, jobID: String,
                            processed: Int, found: Int, label: String) -> Bool {
        guard backfill.windowEnded(planned, walked: walked, skipped: skipped) else { return false }
        writeState(jobID: jobID, state: "running", processed: processed, found: found,
                   window: label, watermarkMs: backfill.watermarkMs, backfill: backfill.cursor,
                   skips: backfill.skips)
        return true
    }

    /// A transport error failed the job: `failed`, the failure streak
    /// bumped, the watermark and the cursor as they are.
    static func jobFailed(jobID: String, processed: Int, found: Int, error: String, newSkips: Int) {
        let counters = terminalCounters(state: "failed",
                                        previousFailures: existingFailureCount(),
                                        previousSkipped: existingSkippedCount(),
                                        newSkips: newSkips)
        writeState(jobID: jobID, state: "failed", processed: processed, found: found,
                   window: error, failures: counters.failures, skipped: counters.skipped)
    }

    /// The plan ran out (or was cancelled): the terminal write. A `done`
    /// stamps the watermark only when the catch-up window completed (with
    /// the plan's time); otherwise it keeps the file's, or none, so the next
    /// crawl's catch-up starts from the last watermark that was earned and
    /// reaches what this one skipped. Returns the terminal state.
    static func jobEnded(jobID: String, cancelled: Bool, processed: Int, found: Int, newSkips: Int,
                         backfill: BackfillProgress) -> String {
        let finalState = cancelled ? "cancelled" : "done"
        let counters = terminalCounters(state: finalState,
                                        previousFailures: existingFailureCount(),
                                        previousSkipped: existingSkippedCount(),
                                        newSkips: newSkips)
        writeState(jobID: jobID, state: finalState, processed: processed, found: found, window: nil,
                   failures: counters.failures, skipped: counters.skipped,
                   watermarkMs: finalState == "done" ? backfill.watermarkMs : nil,
                   backfill: backfill.cursor, skips: backfill.skips)
        return finalState
    }

    /// How the wait for Mail ended: its accounts, or the terminal state
    /// already written (`blocked`, `failed`).
    enum MailAccess: Equatable {
        case accounts([String])
        case stopped(String)
    }

    /// The account listing, and the error number it failed with.
    static func listAccounts() -> (names: [String]?, code: Int?) {
        let names = MailAE.accountList()
        return (names, names == nil ? lastTransportError().number : nil)
    }

    /// Gate the crawl on access to Mail. A refused permission or a closed
    /// Mail is a person's to fix, so the crawl writes `blocked` once and
    /// stops, leaving `failures` as it was (a block is not a failure, and
    /// must not engage the respawn backoff); the indexer re-probes it.
    /// A Mail that is open and allowed but not answering keeps the bounded
    /// wait: its AE layer can stay saturated for many hours, so retry for
    /// ~24 h, heartbeating the state file every attempt, then fail. Each
    /// attempt probes again, so a permission revoked or Mail quit during
    /// the wait turns it into a block at once.
    static func awaitMailAccess(jobID: String,
                                maxWaitAttempts: Int = 1440,  // 24 h at 60 s intervals
                                waitInterval: TimeInterval = 60,
                                access: () -> AccessProbe = { MailAE.automationAccess() },
                                accounts: () -> (names: [String]?, code: Int?) = { listAccounts() },
                                sleep: (TimeInterval) -> Void = { Thread.sleep(forTimeInterval: $0) },
                                progress: (String, Int, Int) -> Void) -> MailAccess {
        func block(_ reason: AccessReason, _ probe: AccessProbe) -> MailAccess {
            writeState(jobID: jobID, state: "blocked", processed: 0, found: 0,
                       window: reason.sentence, reason: reason.rawValue, probe: probe.token)
            progress("blocked", 0, 0)
            return .stopped("blocked")
        }
        for attempt in 0..<maxWaitAttempts {
            if CrawlState.shared.isCancelled { break }
            let check = access()
            if let reason = check.reason, reason.blocks { return block(reason, check) }
            // Only a granted check (code 0) lets a script run. A check that
            // did not answer, or answered with a code nobody maps, may mean
            // access was never asked: a script now would raise the dialog
            // with nobody there (dec-b3hffa), so it costs a wait, and the
            // next attempt asks the check again.
            var diag = check.token
            if check.reason == nil {
                let answer = accounts()
                if let names = answer.names { return .accounts(names) }
                let listing = AccessProbe(name: AccessProbe.mailAccounts, code: answer.code)
                if let reason = listing.reason, reason.blocks { return block(reason, listing) }
                // the token, never Mail's own error text: it can name an
                // account or a mailbox, and the window reaches the status
                diag = listing.token
            }
            writeState(jobID: jobID, state: "waiting_mail", processed: 0, found: 0,
                       window: "attempt \(attempt + 1)/\(maxWaitAttempts) — \(diag)")
            progress("waiting_mail", 0, 0)
            sleep(waitInterval)
        }
        writeState(jobID: jobID, state: "failed", processed: 0, found: 0,
                   window: "Mail unresponsive for 24 h", failures: existingFailureCount() + 1)
        progress("failed", 0, 0)
        return .stopped("failed")
    }

    /// Walk one mailbox for one date window in index-range chunks. Order
    /// detected from dated samples (resampled against the far end when the
    /// first pair is ambiguous); the walk stops at the first confirmed
    /// window edge. A failed chunk retries the SAME range — transient
    /// errors never silently drop messages. Any abort (strikes, zero yield,
    /// identity drift, write failure) surfaces as transportError so the
    /// JOB fails instead of reporting done with holes.
    /// One mailbox-window walk result. `transportError` fails the whole
    /// job; `skipReason` (zero yield / order undetectable) abandons just
    /// this mailbox's window with a diagnostic while the job continues.
    ///
    /// Neither set means the walk ENDED, and the window counts it as walked
    /// for the watermark and the backfill edge: it reached the window's date
    /// edge, the mailbox's end (a counted plan read to its last position, a
    /// blind short read or out-of-range at width 1), or the cap. The cap is
    /// the 20,000 positions `walkPlan` lays out from the newest message (a
    /// counted newest-first or blind walk reads positions 1...20,000, a
    /// counted oldest-first one the 20,000 at the far end), so mail older
    /// than a mailbox's 20,000 newest messages is never read by any window,
    /// in this crawl or the next: it is a fixed bound, not a transient
    /// shortfall, and holding the edge on it would keep any mailbox of more
    /// than 20,000 messages from ever completing its backfill. So the edge
    /// guarantees that every listed mailbox was walked down to the edge or
    /// to its 20,000 newest messages, whichever came first. A walk the
    /// strike budget gave up on never ends here: it is a `transportError`.
    struct WalkOutcome {
        var scanned: Int
        var indexed: Int
        var transportError: String?
        var skipReason: String?
    }

    /// Breaker: when a window accumulates mostly-useless rows (unreadable,
    /// or out-of-window skips) while indexing nothing, further chunks are
    /// wasted reads. The mailbox window is SKIPPED (diagnostic in the state
    /// label) — other mailboxes continue, and the job must not fail (a
    /// failure would loop-respawn against unparseable data). Only FAR-SIDE
    /// out-of-window skips feed this in descending walks; ascending walks
    /// feed all out-of-window skips (their pre-window approach prefix is
    /// the pathological burn case for blind-memoized old mailboxes).
    public static func zeroYieldSkipReason(unreadable: Int, outOfWindow: Int, indexed: Int, threshold: Int = 500) -> String? {
        let useless = unreadable + outOfWindow
        guard useless > threshold, indexed == 0 else { return nil }
        return "skipped: zero yield after \(useless) rows (unreadable \(unreadable), out-of-window \(outOfWindow))"
    }

    /// Order resolution with far-end resample. Returns the resolved
    /// direction plus whether it had to DEFAULT (both samples ambiguous) —
    /// a defaulted order with zero indexed rows later triggers the
    /// order-undetectable skip, so the flag must reflect the FINAL state:
    /// a successful far-end resample clears it (the stale-true variant
    /// falsely skipped resolvable mailboxes).
    public static func resolveOrder(firstSample: Date?, secondSample: Date?, farEndSample: Date?)
        -> (newestFirst: Bool, defaulted: Bool) {
        var order = MailAE.orderFromSamples(firstSample, secondSample)
        if order == nil { order = MailAE.orderFromSamples(firstSample, farEndSample) }
        return (order ?? true, order == nil)
    }

    /// Count failures: retry once with backoff, then fall back to blind
    /// pagination for that mailbox-window — AE counts on large mailboxes
    /// are O(n) and can exceed any timeout, while range reads on the same
    /// mailbox work. A slow count must never fail the job.
    public enum CountAttemptDecision: Equatable {
        case counted(total: Int)
        case retryAfterBackoff
        case enterBlindWalk
    }

    public static func countAttemptDecision(tryNumber: Int, maxAttempts: Int = 2, total: Int?) -> CountAttemptDecision {
        if let t = total { return .counted(total: t) }
        return tryNumber >= maxAttempts ? .enterBlindWalk : .retryAfterBackoff
    }

    /// Blind pagination: a chunk returning fewer rows than requested means
    /// the mailbox is exhausted — process what came back and stop cleanly.
    public static func isShortRead(rows: Int, requested: Int, blind: Bool) -> Bool {
        blind && rows < requested
    }

    /// Result of scanning one chunk: the in-window records to collect (in
    /// processing order), plus honest counters.
    public struct ChunkScan {
        public var records: [CrawlRecord]
        public var scanned: Int
        public var skipped: Int
        public var unreadable: Int
        public var skippedOutOfWindow: Int
        public var edgeCrossed: Bool
        public var orderMisDetected: Bool
        /// Walk-level above-toMs tail AFTER this chunk (0 when reset by a
        /// collect) — thread it back into the next call.
        public var aboveWindowTail: Int
    }

    /// Fold to-recipient addresses into a scanned chunk's records:
    /// `participants` becomes `"sender, to1, to2, …"` (sender first, `", "`
    /// joined, matching the Mirrors.swift attendees convention). Pure and
    /// total: a nil `participants` (no sender) keeps recipients only when
    /// present; ids missing from the map are left untouched; the list is
    /// capped at 20 addresses and de-duplicated case-insensitively
    /// (send-from-self keeps the sender out of the recipient tail).
    public static func applyRecipients(_ records: [CrawlRecord], recipients: [String: [String]]) -> [CrawlRecord] {
        records.map { rec in
            guard let tos = recipients[rec.id], !tos.isEmpty else { return rec }
            var r = rec
            var seen = Set<String>()
            var parts: [String] = []
            let sender = r.participants.flatMap { $0.isEmpty ? nil : $0 }
            if let sender { parts.append(sender) }
            for to in tos {
                let key = to.lowercased()
                guard !key.isEmpty, parts.count < 20 else { continue }
                // the sender renders as "Name <addr>" — a to-address
                // already contained in the sender string is the same
                // participant (send-from-self), not a new one
                if let sender, sender.lowercased().contains(key) { continue }
                guard !seen.contains(key) else { continue }
                seen.insert(key)
                parts.append(to)
            }
            guard !parts.isEmpty else { return rec }
            r.participants = parts.joined(separator: ", ")
            return r
        }
    }

    /// Pure per-chunk core of the walk: maps one chunk's rows through the
    /// record mapping and the direction-aware window decision. `reverseRows`
    /// reverses within-chunk iteration (only counted oldest-first plans,
    /// which are laid out far-end-first); `edgeAscending` selects the edge
    /// polarity (only blind oldest-first walks end above toMs — everything
    /// else ends below fromMs). Splitting these two roles was the round-2
    /// critical fix: one combined flag mis-poled counted newest-first
    /// backfill windows (0 rows indexed per window).
    public static func scanChunk(_ rows: [NSAppleEventDescriptor?], window: CrawlWindow,
                                 reverseRows: Bool, edgeAscending: Bool,
                                 account: String, mailbox: String, includeContent: Bool,
                                 edgeTolerance: Int = 2, orderMisDetectTail: Int = 36,
                                 hasCollected: Bool = false, aboveWindowTail: Int = 0) -> ChunkScan {
        var scan = ChunkScan(records: [], scanned: 0, skipped: 0, unreadable: 0,
                             skippedOutOfWindow: 0, edgeCrossed: false, orderMisDetected: false,
                             aboveWindowTail: aboveWindowTail)
        var stale = 0
        var seenCollect = hasCollected  // walk-level: tripwire only arms after rows were indexed
        for row in reverseRows ? rows.reversed() : rows {
            scan.scanned += 1
            guard let record = MailAE.recordFromRow(row, account: account, mailbox: mailbox,
                                                    includeContent: includeContent),
                  let ms = record.start_ms else {
                scan.skipped += 1
                scan.unreadable += 1
                continue
            }
            let (decision, newStale) = rowDecision(ms: ms, fromMs: window.fromMs, toMs: window.toMs,
                                                   edgeAscending: edgeAscending,
                                                   staleSoFar: stale, tolerance: edgeTolerance)
            stale = newStale
            // FAR-SIDE skips feed the zero-yield breaker. The rule is
            // deliberately asymmetric: DESCENDING walks exclude their
            // approach side (above toMs — previous windows' volume; a large
            // prefix is NORMAL and must not false-trip the breaker), while
            // ASCENDING walks feed ALL out-of-window skips — their
            // pre-window approach prefix is exactly the pathological burn
            // (a blind-memoized Archive/Sent entirely older than the
            // window) that the breaker exists to stop.
            let farSide = edgeAscending ? true : (ms < window.fromMs)
            switch decision {
            case .edge:
                scan.edgeCrossed = true
                return scan
            case .skip:
                scan.skipped += 1
                if farSide {
                    scan.skippedOutOfWindow += 1
                } else if !edgeAscending, seenCollect, ms >= window.toMs {
                    // DESCENDING walks with a defaulted order: a long run of
                    // above-toMs rows AFTER rows were collected means the
                    // order was mis-detected — flag it (the caller skips the
                    // window; the job continues). The tail is WALK-level:
                    // production chunks are ≤ 12 rows, so the counter must
                    // thread across chunks (3 chunks' worth trips it).
                    scan.aboveWindowTail += 1
                    if scan.aboveWindowTail > orderMisDetectTail {
                        scan.orderMisDetected = true
                    }
                }
                continue
            case .collect:
                seenCollect = true
                scan.aboveWindowTail = 0
                scan.records.append(record)
            }
        }
        return scan
    }

    /// The two independent walk-direction roles for a mailbox-window walk —
    /// shared by production and the scanChunk table test so they cannot
    /// diverge:
    /// - reverseRows: reverse within-chunk iteration (only counted
    ///   oldest-first plans are laid out far-end-first)
    /// - edgeAscending: which window bound ends the walk (only blind
    ///   oldest-first walks end above toMs)
    public static func flagsForWalk(blind: Bool, newestFirstResolved: Bool) -> (reverseRows: Bool, edgeAscending: Bool) {
        (reverseRows: !blind && !newestFirstResolved,
         edgeAscending: blind && !newestFirstResolved)
    }

    /// Halve a blind chunk on an out-of-range failure: the lower half is
    /// retried first, the upper half queued behind it. nil for a width-1
    /// range (nothing left to halve).
    ///
    /// The no-7 invariant is PROVEN only for widths ≤ 12 — the production
    /// widths (chunkSize 12, halving 12→6+6→3+3→2+1→1+1). Wider inputs may
    /// split into a 7-wide piece, so the caller contract pins width ≤ 12.
    public static func halve(_ range: ClosedRange<Int>) -> (lower: ClosedRange<Int>, upper: ClosedRange<Int>)? {
        precondition(range.count <= 12, "halve() no-7 invariant is only proven for widths <= 12")
        guard range.count > 1 else { return nil }
        let mid = range.lowerBound + range.count / 2 - 1
        return (range.lowerBound...mid, (mid + 1)...range.upperBound)
    }

    /// How to classify a FAILED blind chunk read. Mail ERRORS on
    /// out-of-range reads (-1719 Invalid index, live-verified) — that is
    /// the end-of-mailbox signal: halve at width > 1, stop cleanly at
    /// width 1 (the read frontier). ANY other failure (-1712 timeouts,
    /// executor busy, unusable replies) is transient and takes the strike
    /// budget — halving against a wedged executor would cascade 12→1 in
    /// milliseconds and silently stop the walk.
    public enum BlindReadDecision: Equatable {
        case halve
        case endOfMailbox
        case transientStrike
    }

    public static func blindReadDecision(errorNumber: Int?, width: Int, rangeErrorCode: Int = -1719) -> BlindReadDecision {
        if errorNumber == rangeErrorCode {
            return width > 1 ? .halve : .endOfMailbox
        }
        return .transientStrike
    }

    /// Direction-aware window decision for one dated row. Walks with the
    /// ASCENDING edge (blind oldest-first — dates increase with position)
    /// end ABOVE toMs — half-open: a row exactly AT toMs is out — and their
    /// pre-window rows are ordinary skips (the stale edge must not fire on
    /// them). All other walks (dates decrease with each step — counted
    /// newest-first and counted oldest-first plan layouts) end BELOW
    /// fromMs.
    public enum RowDecision: Equatable {
        case collect
        case skip
        case edge
    }

    public static func rowDecision(ms: Int64, fromMs: Int64, toMs: Int64, edgeAscending: Bool,
                                   staleSoFar: Int, tolerance: Int = 2) -> (decision: RowDecision, stale: Int) {
        if edgeAscending {
            if ms >= toMs {
                let stale = staleSoFar + 1
                return (stale > tolerance ? .edge : .skip, stale)
            }
            return (ms >= fromMs ? .collect : .skip, staleSoFar)
        }
        if ms < fromMs {
            let stale = staleSoFar + 1
            return (stale > tolerance ? .edge : .skip, stale)
        }
        return (ms < toMs ? .collect : .skip, staleSoFar)
    }

    /// Best-effort transport diagnostic for abort/skip reasons: prefers
    /// the last MailAE error (message + error number), falls back to
    /// `fallback` when nothing was recorded. (message, number) are
    /// snapshotted under ONE lock so the pair always comes from the same
    /// execution; the number is appended unless the message already
    /// carries it PAREN-DELIMITED — a bare substring check would let
    /// "-17120" suppress "-1712". Testable seam for the abort-reason
    /// formatting.
    public static func transportDiagnostic(_ fallback: String) -> String {
        let snap = lastTransportError()
        guard let err = snap.message, !err.isEmpty else { return fallback }
        guard let n = snap.number, !err.contains("(\(n))") else { return err }
        return "\(err) (\(n))"
    }

    /// Terminal state-file counters: failed bumps the failure streak
    /// (drives the Rust respawn backoff), done zeroes it, cancelled
    /// preserves it; skipped-mailbox counts accumulate for operators.
    public static func terminalCounters(state: String, previousFailures: Int, previousSkipped: Int, newSkips: Int)
        -> (failures: Int?, skipped: Int) {
        let failures: Int?
        switch state {
        case "failed": failures = previousFailures + 1
        case "done": failures = 0
        default: failures = nil  // cancelled and anything else: preserve
        }
        return (failures, previousSkipped + newSkips)
    }

    static func crawlMailbox(jobID: String, account: String, mailboxAt: Int, mailbox: String,
                             window: CrawlWindow, includeContent: Bool,
                             staging: URL, seq: SeqCounter,
                             blindMailboxes: inout Set<String>,
                             progress: @escaping (String, Int, Int) -> Void) -> WalkOutcome {
        func abort(_ scanned: Int, _ indexed: Int, _ reason: String) -> WalkOutcome {
            CrawlState.shared.setFlushPending(nil)
            return WalkOutcome(scanned: scanned, indexed: indexed, transportError: reason, skipReason: nil)
        }
        func skip(_ scanned: Int, _ indexed: Int, _ reason: String) -> WalkOutcome {
            CrawlState.shared.setFlushPending(nil)
            return WalkOutcome(scanned: scanned, indexed: indexed, transportError: nil, skipReason: reason)
        }

        // ── identity of this mailbox-window across windows ──
        let blindKey = "\(account)|\(mailbox)"
        // 12 records per script keeps each execution (~3-5 s/message on the
        // big INBOX) well inside the script's own 240 s event timeout.
        let chunkSize = 12

        var scanned = 0
        var indexed = 0
        var skipped = 0
        var unreadable = 0  // rows that produced no usable record (drives the zero-yield breaker)
        var skippedOutOfWindow = 0  // dated rows outside the window (also feeds the breaker)
        var aboveWindowTail = 0  // consecutive above-toMs rows after a collect — WALK-level, threads through scanChunk
        var edgeCrossed = false
        var writeFailed = false
        var orderWasDefaulted = false  // set after the probe; drives the order-undetectable skip
        var orderMisDetectedWalk = false  // set when a defaulted-order descending walk proves itself wrong
        var baseLabel = "\(window.fromMs)-\(window.toMs)"

        func label() -> String {
            skipped > 0 ? "\(baseLabel) skipped=\(skipped)" : baseLabel
        }

        /// fresh state file + stderr line (keeps updated_at alive through
        /// backoff windows and carries the skipped counter)
        func heartbeat() {
            writeState(jobID: jobID, state: "running",
                       processed: CrawlState.shared.snapshot.processed,
                       found: CrawlState.shared.snapshot.found,
                       window: label())
            progress("running", CrawlState.shared.snapshot.processed, CrawlState.shared.snapshot.found)
        }

        // ── count: up to 2 attempts (decision-driven), then BLIND WALK ──
        // AE counts on large mailboxes are O(n) and can exceed any timeout,
        // while range reads on the same mailbox work — a failed count enters
        // blind pagination instead of failing the job. Once a mailbox has
        // gone blind, later windows skip the count attempts entirely
        // (memoized — 2×360 s per window per job would otherwise add up to
        // hours of failed counting).
        var total: Int? = nil
        var countAttempts = 0
        let memoizedBlind = blindMailboxes.contains(blindKey)
        // a memoized-blind mailbox never attempts a count — the diagnostic
        // must say so, not claim an unknown count failure
        var countDiagnostic = memoizedBlind
            ? "blind — count skipped by memoization"
            : "unknown count failure"
        if !memoizedBlind {
            while total == nil {
                if CrawlState.shared.isCancelled { break }
                countAttempts += 1
                if let t = MailAE.countMessages(mailboxAt: mailboxAt, account: account) {
                    total = t
                    blindMailboxes.remove(blindKey)  // Mail calmed — count normally again
                    break
                }
                countDiagnostic = lastError ?? countDiagnostic
                let decision = MailCrawler.countAttemptDecision(tryNumber: countAttempts, total: nil)
                if case .enterBlindWalk = decision {
                    blindMailboxes.insert(blindKey)
                    break  // total stays nil → blind mode
                }
                // .retryAfterBackoff
                heartbeat()
                Thread.sleep(forTimeInterval: 5)
            }
        }
        let blind = memoizedBlind || total == nil
        if blind {
            blindMailboxes.insert(blindKey)
            baseLabel = "blind walk (count failed) \(window.fromMs)-\(window.toMs)"
        }

        guard !blind || MailAE.mailRunning() else {
            return abort(0, 0, "Mail stopped before the blind walk of \(mailbox)")
        }
        if let t = total {
            guard t > 0 else { return WalkOutcome(scanned: 0, indexed: 0, transportError: nil, skipReason: nil) }
        }
        var totalValue = total ?? 0

        // Blind walks have no count: the cap alone bounds the plan, and the
        // walk discovers the mailbox end via short/failed reads.
        let walkLimit = blind ? 20_000 : min(totalValue, 20_000)

        let pending = PendingBatch()
        let flushLock = NSLock()

        func flush() -> Bool {
            flushLock.lock(); defer { flushLock.unlock() }
            let recs = pending.drain()
            guard !recs.isEmpty else { return true }
            if writeBatch(staging: staging, jobID: jobID, seq: seq.value, records: recs) {
                seq.value += 1
                return true
            }
            // put the records back — a later flush (e.g. from the SIGTERM
            // handler) must get another chance at them
            pending.refill(recs)
            return false
        }
        CrawlState.shared.setFlushPending { flush() }

        /// Returns false on a batch-write failure (the walk must stop).
        func collect(_ record: CrawlRecord) -> Bool {
            pending.append(record)
            indexed += 1
            // Small staged batches keep the index fresh while Mail is slow;
            // the JSONL handoff tolerates any record count per file.
            if pending.count() >= 50 {
                return flush()
            }
            return true
        }

        /// Process one chunk: pure scan (mapping + direction-aware window
        /// decision), then fold the results into the walk counters. Returns
        /// true when the window edge is CONFIRMED: more than 2 out-of-window
        /// rows (one mis-dated row must not end the whole window walk).
        /// Direction-aware: descending walks (newest-first mailboxes) end
        /// BELOW fromMs; ascending walks (oldest-first mailboxes, incl. the
        /// forced position-1 blind plan) end ABOVE toMs — pre-window rows
        /// there are ordinary skips, not an edge. Sets
        /// `orderMisDetectedWalk` when a defaulted-order descending walk
        /// proves itself wrong mid-walk (long above-window tail after
        /// collected rows).
        @discardableResult
        func process(_ rows: [NSAppleEventDescriptor?], start: Int, end: Int,
                     reverseRows: Bool, edgeAscending: Bool) -> Bool {
            let scan = MailCrawler.scanChunk(rows, window: window, reverseRows: reverseRows,
                                             edgeAscending: edgeAscending, account: account, mailbox: mailbox,
                                             includeContent: includeContent, hasCollected: indexed > 0,
                                             aboveWindowTail: aboveWindowTail)
            scanned += scan.scanned
            skipped += scan.skipped
            unreadable += scan.unreadable
            skippedOutOfWindow += scan.skippedOutOfWindow
            aboveWindowTail = scan.aboveWindowTail
            if scan.orderMisDetected {
                orderMisDetectedWalk = true
            }
            // Best-effort recipient enrichment BEFORE staging: `to`
            // searches need recipient addresses in the index. A nil fetch
            // (script error / Mail wedged) degrades this chunk to
            // sender-only — it must never fail the walk.
            let enriched: [CrawlRecord]
            if scan.records.isEmpty {
                enriched = scan.records
            } else if let tos = MailAE.readToRecipients(mailboxAt: mailboxAt, account: account,
                                                        start: start, end: end) {
                enriched = MailCrawler.applyRecipients(scan.records, recipients: tos)
            } else {
                enriched = scan.records
            }
            for record in enriched where !collect(record) {
                writeFailed = true
            }
            return scan.edgeCrossed
        }

        /// Per-window breaker + order-ambiguity diagnostic. A zero-yield or
        /// defaulted-order window is SKIPPED (never a job failure): other
        /// mailboxes continue and the job must not loop-respawn against
        /// unparseable data.
        func zeroYieldCheck() -> String? {
            if let reason = MailCrawler.zeroYieldSkipReason(unreadable: unreadable, outOfWindow: skippedOutOfWindow,
                                                            indexed: indexed) {
                return reason
            }
            if orderWasDefaulted, indexed == 0 {
                return "skipped: order undetectable — no dated rows to orient the walk"
            }
            return nil
        }

        // First chunk doubles as the order probe (positions shift as mail
        // arrives, but ids dedupe at ingest, so overlap is harmless).
        // walkPlan guarantees no chunk is exactly 7 wide (bundle property
        // count) — such replies are structurally ambiguous.
        let (_, probeRange, _) = MailAE.walkPlan(total: blind ? walkLimit : totalValue,
                                                 walkLimit: walkLimit,
                                                 chunkSize: chunkSize, newestFirst: true,
                                                 avoidWidth: 7)
        let probe: [NSAppleEventDescriptor?]?
        var probeEnd = probeRange.upperBound
        if blind {
            // no total: an out-of-range read ERRORS (-1719 Invalid index),
            // so shrink the probe window until Mail answers. A width-1
            // -1719 means the mailbox is EMPTY → skip with diagnostic;
            // persistent non-range failures take a small strike budget and
            // then abort with the diagnostic.
            var rows: [NSAppleEventDescriptor?]? = nil
            var end = probeRange.upperBound
            var probeStrikes = 0
            while end >= 1 {
                if CrawlState.shared.isCancelled { break }
                rows = MailAE.readProperties(mailboxAt: mailboxAt, account: account, start: 1, end: end,
                                             includeContent: includeContent)
                if rows != nil { probeEnd = end; break }
                if lastErrorNumber == -1719 {
                    if end == 1 {
                        return skip(0, 0, "skipped: mailbox appears empty (count also failed: \(countDiagnostic))")
                    }
                    end = end / 2
                    heartbeat()
                    Thread.sleep(forTimeInterval: 1)
                } else {
                    probeStrikes += 1
                    if probeStrikes >= 2 {
                        return abort(0, 0, "blind probe read failed for \(mailbox) — \(transportDiagnostic("unknown error"))")
                    }
                    heartbeat()
                    Thread.sleep(forTimeInterval: min(60, Double(5 * probeStrikes)))
                }
            }
            probe = rows
        } else {
            probe = MailAE.readProperties(mailboxAt: mailboxAt, account: account,
                                          start: probeRange.lowerBound, end: probeRange.upperBound,
                                          includeContent: includeContent)
        }
        guard let probe, !probe.isEmpty else {
            let why = blind
                ? "count failed (\(countDiagnostic)) and the blind probe read failed for \(mailbox) — \(transportDiagnostic("unknown error"))"
                : "probe read failed for \(mailbox) — \(transportDiagnostic("unknown error"))"
            return abort(0, 0, why)
        }
        var secondSample: Date? = nil
        if probe.count >= 2 { secondSample = MailAE.dateFromRow(probe[1]) }
        var farEndSample: Date? = nil
        // far-end resample only pays a read when the first pair is ambiguous;
        // it needs a total, so blind mode skips it (resolveOrder tolerates nil)
        if !blind,
           MailAE.orderFromSamples(MailAE.dateFromRow(probe[0]), secondSample) == nil,
           totalValue > probeRange.upperBound,
           let lastRows = MailAE.readProperties(mailboxAt: mailboxAt, account: account,
                                                start: totalValue, end: totalValue, includeContent: includeContent),
           !lastRows.isEmpty {
            farEndSample = MailAE.dateFromRow(lastRows[0])
        }
        // resolveOrder recomputes `defaulted` AFTER the resample — a stale
        // defaulted flag falsely skipped resolvable mailboxes
        let (newestFirstResolved, orderWasAmbiguous) = MailCrawler.resolveOrder(
            firstSample: MailAE.dateFromRow(probe[0]),
            secondSample: secondSample,
            farEndSample: farEndSample)
        orderWasDefaulted = orderWasAmbiguous

        // Blind walks FORCE the newest-first plan shape (anchored at
        // position 1, ascending): a far-end-anchored plan would fabricate
        // position `cap` and read out-of-range immediately. Counted walks
        // keep the order-shaped plans.
        //
        // The resolved order drives TWO SEPARATE roles — do not merge them:
        // - reverseRows: reverse within-chunk iteration. Only counted
        //   oldest-first plans are laid out far-end-first (position-
        //   descending), so only they reverse. Blind plans are anchored at
        //   position 1 in BOTH orders and iterate as-is.
        // - edgeAscending: which window bound ends the walk. Only blind
        //   oldest-first walks (ascending dates with position) end ABOVE
        //   toMs; every other walk ends BELOW fromMs. One combined flag
        //   mis-poled counted newest-first backfill windows (0 rows per
        //   window — the round-2 critical regression).
        var (walkRanges, _, processProbe) = MailAE.walkPlan(total: blind ? walkLimit : totalValue,
                                                            walkLimit: walkLimit,
                                                            chunkSize: chunkSize,
                                                            newestFirst: blind ? true : newestFirstResolved,
                                                            avoidWidth: 7)
        let (reverseRows, edgeAscending) = MailCrawler.flagsForWalk(blind: blind,
                                                                    newestFirstResolved: newestFirstResolved)
        if processProbe {
            edgeCrossed = process(probe, start: probeRange.lowerBound, end: probeRange.upperBound,
                                  reverseRows: reverseRows, edgeAscending: edgeAscending)
            if orderMisDetectedWalk {
                let flushed = flush()
                CrawlState.shared.setFlushPending(nil)
                if !flushed {
                    return abort(scanned, indexed, "batch write failed for \(mailbox) — \(transportDiagnostic("unknown error"))")
                }
                return skip(scanned, indexed, "skipped: order mis-detected mid-walk — the defaulted order ran against the real layout (\(scanned) rows scanned, \(indexed) indexed)")
            }
            if let reason = zeroYieldCheck() { return skip(scanned, indexed, reason) }
            // a SHRUNK blind probe succeeded below the full first chunk:
            // the unread tail would otherwise be skipped — re-queue it
            if blind, probeEnd < probeRange.upperBound {
                var tail = (probeEnd + 1)...probeRange.upperBound
                if tail.count == 7 {
                    // keep the bundle-ambiguity invariant on re-queued tails
                    let halves = MailCrawler.halve(tail)!
                    walkRanges.insert(halves.upper, at: 1)
                    tail = halves.lower
                }
                walkRanges.insert(tail, at: 1)
            }
        }

        var i = processProbe ? 1 : 0  // newest-first: plan[0] IS the probe range
        var consecutiveFailures = 0
        var abortReason: String?
        walk: while i < walkRanges.count, !edgeCrossed, consecutiveFailures < 3, !writeFailed,
              indexed < walkLimit, abortReason == nil {
            if CrawlState.shared.isCancelled {
                CrawlState.shared.signalCancelledObserved()
                break
            }
            let range = walkRanges[i]
            if !blind, range.lowerBound > totalValue {
                i += 1
                continue
            }
            // identity guard: the enumeration order can shift between listing
            // and use — a stale index would silently mislabel every record.
            // A transient nil shares the strike budget; a definitive name
            // mismatch aborts immediately.
            if !MailAE.healthy() {
                consecutiveFailures += 1
                if consecutiveFailures >= 3 {
                    abortReason = "3 consecutive health-check failures in \(mailbox) — \(transportDiagnostic("Mail unresponsive"))"
                    break
                }
                heartbeat()
                Thread.sleep(forTimeInterval: min(60, Double(5 * consecutiveFailures)))
                continue  // retry the same range
            }
            switch MailAE.identityDecision(currentName: MailAE.mailboxName(at: mailboxAt, account: account),
                                           expected: mailbox, mailboxAt: mailboxAt, account: account,
                                           consecutiveFailures: consecutiveFailures) {
            case .verified:
                break
            case .retrySame:
                consecutiveFailures += 1
                heartbeat()
                Thread.sleep(forTimeInterval: min(60, Double(5 * consecutiveFailures)))
                continue  // retry the revalidation (same range)
            case .abort(let reason):
                abortReason = reason
            }
            if abortReason != nil { break }
            if let rows = MailAE.readProperties(mailboxAt: mailboxAt, account: account,
                                                start: range.lowerBound, end: range.upperBound,
                                                includeContent: includeContent) {
                consecutiveFailures = 0
                i += 1
                // gentle pacing: a pause between chunks keeps Mail's event
                // queue responsive for the user's interactive Mail use
                Thread.sleep(forTimeInterval: 1)
                edgeCrossed = process(rows, start: range.lowerBound, end: range.upperBound,
                                      reverseRows: reverseRows, edgeAscending: edgeAscending)
                if orderMisDetectedWalk {
                    let flushed = flush()
                    CrawlState.shared.setFlushPending(nil)
                    if !flushed {
                        return abort(scanned, indexed, "batch write failed for \(mailbox) — \(transportDiagnostic("unknown error"))")
                    }
                    return skip(scanned, indexed, "skipped: order mis-detected mid-walk — the defaulted order ran against the real layout (\(scanned) rows scanned, \(indexed) indexed)")
                }
                heartbeat()
                if let reason = zeroYieldCheck() {
                    // skip this mailbox's window (diagnostic in the state
                    // label) and let the remaining mailboxes continue —
                    // but a batch-write failure still fails the job
                    let flushed = flush()
                    CrawlState.shared.setFlushPending(nil)
                    if !flushed {
                        return abort(scanned, indexed, "batch write failed for \(mailbox) — \(transportDiagnostic("unknown error"))")
                    }
                    return skip(scanned, indexed, reason)
                }
                if MailCrawler.isShortRead(rows: rows.count, requested: range.count, blind: blind) {
                    // blind mode: a chunk returning FEWER rows than asked
                    // means the mailbox is exhausted — what came back is
                    // already processed; stop the walk cleanly
                    break
                }
            } else if blind {
                // Blind pagination with no known total: classify the failure.
                // -1719 (Invalid index) at the read frontier is the
                // end-of-mailbox signal — halve at width > 1 (halving from 12
                // never produces a 7-wide bundle-ambiguous piece), stop
                // cleanly at width 1. ANY other failure is transient and
                // takes the strike budget (halving against a wedged executor
                // would cascade 12→1 in milliseconds and silently stop).
                heartbeat()
                switch MailCrawler.blindReadDecision(errorNumber: lastErrorNumber,
                                                     width: range.count) {
                case .halve:
                    let halves = MailCrawler.halve(range)!
                    walkRanges[i] = halves.lower
                    walkRanges.insert(halves.upper, at: i + 1)
                    Thread.sleep(forTimeInterval: 1)
                case .endOfMailbox:
                    break walk
                case .transientStrike:
                    consecutiveFailures += 1
                    if consecutiveFailures >= 3 {
                        abortReason = "3 consecutive blind-read failures in \(mailbox) at \(range.lowerBound)-\(range.upperBound) — \(transportDiagnostic("unknown error"))"
                    } else {
                        Thread.sleep(forTimeInterval: min(60, Double(5 * consecutiveFailures)))
                    }
                }
            } else {
                // refresh the count first: ranges beyond a shrunken mailbox
                // evaporate instead of counting as transport failures
                let refreshed = MailAE.countMessages(mailboxAt: mailboxAt, account: account)
                if let nt = refreshed, nt != totalValue { totalValue = nt }
                switch MailAE.failureDecision(range: range, refreshedTotal: refreshed,
                                              consecutiveFailures: consecutiveFailures + 1) {
                case .advance:
                    i += 1
                    consecutiveFailures = 0  // fresh strike budget for the next range
                case .abort:
                    consecutiveFailures = 3
                    abortReason = "3 consecutive chunk-read failures in \(mailbox) at \(range.lowerBound)-\(range.upperBound) — \(transportDiagnostic("unknown error"))"
                case .retrySame:
                    consecutiveFailures += 1
                    heartbeat()
                    Thread.sleep(forTimeInterval: min(60, Double(5 * consecutiveFailures)))
                }
            }
        }
        if CrawlState.shared.isCancelled {
            CrawlState.shared.signalCancelledObserved()
        }
        let flushed = flush()
        CrawlState.shared.setFlushPending(nil)
        if writeFailed || !flushed {
            return abort(scanned, indexed, "batch write failed for \(mailbox) — \(transportDiagnostic("unknown error"))")
        }
        if let abortReason {
            return abort(scanned, indexed, abortReason)
        }
        return WalkOutcome(scanned: scanned, indexed: indexed, transportError: nil, skipReason: nil)
    }

    /// Synchronous crawl used by the detached `bite-crawl` worker process.
    /// Returns the terminal state ("done"/"failed"/"cancelled"/"blocked") plus the
    /// batch sequence counter so mirror crawls continue the same job's
    /// numbering instead of colliding with mail batches. jobID comes from
    /// the caller — one source of truth for the state file and batch names.
    ///
    /// The Mail part is `runMailPass`: the disk pass when the probe this
    /// pass began with (`MailDiskLog`) says `ready`, else the Apple Events
    /// crawl (`runJob`). The disk pass stages through the same staging dir,
    /// job id and `seq` as the mirrors after it, needs no access to Mail and
    /// sends no Apple Event; with `--no-body` it reads no `.emlx` file (a
    /// new row is staged title-only and its body read by a later pass, a
    /// changed row whose body is indexed is held, so no body is wiped).
    public static func runCrawlWorker(jobID: String, windowDays: Int, storeBody: Bool,
                                      mailboxFilter: String?, forceFull: Bool,
                                      progress: @escaping (String, Int, Int) -> Void)
        -> (state: String, seq: SeqCounter) {
        let seq = SeqCounter(0)
        writeState(jobID: jobID, state: "running", processed: 0, found: 0, window: nil)
        let terminal = runMailPass(
            jobID: jobID, mailboxFilter: mailboxFilter, forceFull: forceFull,
            probe: mailDiskDisabledByEnvironment() ? nil : MailDiskLog.shared.current(),
            snapshot: MailDiskCrawl.snapshotURL(),
            disk: { request in
                let staging = stagingDir()
                sweepStaleTmp(at: staging)
                // the probe said ready moments ago; the pass's own opens
                // still stop with a typed reason if that changed since
                return MailDiskCrawl.run(probe: { .ready },
                                         body: storeBody ? nil : { _, _, _ in .failure(.missing) },
                                         snapshot: request.snapshot,
                                         sink: .staging(staging, jobID: jobID, seq: seq),
                                         restageAll: request.restageAll,
                                         acceptRemovals: request.acceptRemovals,
                                         isCancelled: { CrawlState.shared.isCancelled },
                                         progress: { rows, staged in progress("running", rows, staged) })
            },
            appleEvents: {
                runJob(jobID: jobID, windowDays: windowDays, storeBody: storeBody,
                       mailboxFilter: mailboxFilter, forceFull: forceFull,
                       seq: seq, progress: progress)
            },
            progress: progress)
        return (terminal, seq)
    }

    // ── the Mail pass: from disk, or through Apple Events (int-20h904) ──

    /// `mail_source` of a pass that read Mail's own files.
    public static let mailSourceDisk = "disk"
    /// `mail_source` of a pass that ran the Apple Events crawl.
    public static let mailSourceAppleEvents = "apple_events"

    /// The window label and the log line naming a pass's source: tokens
    /// only, never a path, account or mailbox.
    public static func mailPassLabel(_ source: String, reason: String? = nil) -> String {
        reason.map { "mail pass: \(source) (\($0))" } ?? "mail pass: \(source)"
    }

    static func logMailPass(_ line: String) {
        FileHandle.standardError.write(Data("[worker] \(line)\n".utf8))
    }

    /// What the worker asks of one disk pass (`MailDiskCrawl.run`'s
    /// `snapshot`, `restageAll` and `acceptRemovals`).
    public struct MailDiskPassRequest: Equatable {
        public let snapshot: URL
        public let restageAll: Bool
        public let acceptRemovals: Bool
    }

    /// How a disk pass ended for `runMailPass`.
    enum DiskPassOutcome: Equatable {
        /// The terminal state written: `done`, `cancelled` or `failed`.
        case finished(String)
        /// Stopped before it could finish with a not-ready reason: this pass
        /// runs the Apple Events crawl instead.
        case fellBack(MailDiskCrawlStop)
    }

    /// The Mail part of one crawl pass, disk or Apple Events (int-20h904#ac1,
    /// #ac5). Returns the terminal state, as `runJob` does.
    ///
    /// Only a pass over all of Mail may read the disk: a bulk job (`bulk-*`)
    /// and a crawl filtered to one mailbox run `appleEvents` and leave
    /// `mail_source` as the file holds it. For a pass over all of Mail:
    ///
    /// - `probe` (the state `MailDiskLog` holds for this pass) is `ready`:
    ///   `disk` runs with `snapshot`, which holds the disk watermark (no
    ///   copy of it goes in the crawl state). With no usable
    ///   `mail_completed_at` (a first crawl, a wiped or rebuilt index, whose
    ///   rows a kept snapshot would wrongly say are there) the snapshot and
    ///   its suspicious-stop count are deleted first, so the pass re-stages
    ///   every live row of the horizon, as the Apple Events crawl resets its
    ///   backfill cursor then; otherwise it resumes from the snapshot,
    ///   whatever passes ran in between. `--full` (`forceFull`) with a usable
    ///   watermark keeps the snapshot, so removals are still found against
    ///   it, and asks the pass to re-stage every live row (`restageAll`) and
    ///   to accept a mass removal (`acceptRemovals`: a person asked for a
    ///   rebuild); a `--full` that stops leaves the snapshot as it was. Finished: `done` with `mail_completed_at` stamped
    ///   with the pass's start and every backfill key dropped (the disk
    ///   covers the horizon in one pass), or, when rows were left to the
    ///   next pass by the row budget, the same stamp with the backfill
    ///   cursor started over at it (`backfill_edge_ms` = the stamp,
    ///   `backfill_complete: false`: pending until a disk pass completes, and
    ///   a whole-horizon backfill for an Apple Events pass that takes
    ///   over); `cancelled` as the Apple Events crawl writes it; a
    ///   batch or snapshot that could not be written is `failed`, counted.
    ///   Any other stop (a not-ready reason, `query_error`, `too_many_rows`,
    ///   `suspicious_removal`, `snapshot_write_failed`: every batch staged
    ///   but the snapshot not replaced) falls back to Apple Events for this
    ///   pass.
    /// - not `ready` (or no probe ran): Apple Events, as before.
    ///
    /// Every Apple Events pass writes `mail_source: apple_events` with the
    /// reason as `mail_source_reason`; a disk pass `mail_source: disk`. An
    /// Apple Events pass after a disk pass finds a watermark and no cursor,
    /// which it reads as a backfill already complete (the disk covered the
    /// horizon), so it walks the delta only and no stale cursor of an
    /// earlier Apple Events pass survives a finished disk pass.
    static func runMailPass(jobID: String, mailboxFilter: String?, forceFull: Bool,
                            probe: MailDiskState?, snapshot: URL,
                            nowMs: () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) },
                            disk: (MailDiskPassRequest) -> MailDiskCrawlResult,
                            appleEvents: () -> String,
                            progress: (String, Int, Int) -> Void) -> String {
        CrawlState.shared.setMailboxFiltered(mailboxFilter != nil)
        guard mailboxFilter == nil, !jobID.hasPrefix("bulk-") else { return appleEvents() }
        var fallback: String?
        if let probe {
            if let notReady = MailDiskCrawlStop(probe) {
                fallback = notReady.token
            } else {
                switch diskPass(jobID: jobID, forceFull: forceFull, snapshot: snapshot, nowMs: nowMs,
                                disk: disk, progress: progress) {
                case .finished(let terminal): return terminal
                case .fellBack(let stop): fallback = stop.token
                }
            }
        }
        CrawlState.shared.setMailSource(mailSourceAppleEvents, reason: fallback)
        let label = mailPassLabel(mailSourceAppleEvents, reason: fallback)
        logMailPass(label)
        writeState(jobID: jobID, state: "running", processed: 0, found: 0, window: label)
        return appleEvents()
    }

    /// `BITE_MAIL_DISK=0` (or `off`, `false`, `no`) in the worker's
    /// environment keeps the Mail pass on Apple Events, as the tools do.
    static func mailDiskDisabledByEnvironment(
        _ env: [String: String] = ProcessInfo.processInfo.environment
    ) -> Bool {
        guard let v = env["BITE_MAIL_DISK"]?.trimmingCharacters(in: .whitespaces).lowercased() else { return false }
        return ["0", "off", "false", "no"].contains(v)
    }

    /// One disk pass and its terminal write; see `runMailPass`.
    static func diskPass(jobID: String, forceFull: Bool, snapshot: URL, nowMs: () -> Int64,
                         disk: (MailDiskPassRequest) -> MailDiskCrawlResult,
                         progress: (String, Int, Int) -> Void) -> DiskPassOutcome {
        let started = nowMs()
        let resumable = usableWatermark(nowMs: started, existingMailCompletedAtMs()) != nil
        if !resumable {
            // nothing the snapshot says is known can be trusted to be in the
            // index: start from nothing, its suspicious-stop count with it
            try? FileManager.default.removeItem(at: snapshot)
            MailDiskCrawl.setSuspiciousCount(0, snapshot: snapshot)
        }
        let request = MailDiskPassRequest(snapshot: snapshot, restageAll: forceFull && resumable,
                                          acceptRemovals: forceFull)
        // only this pass's own finish stamps the watermark: a `done` written
        // after it (the post-mirror one) keeps that stamp, or the file's
        CrawlState.shared.setJobWatermark(nil)
        CrawlState.shared.setWatermarkFromCatchUpOnly(true)
        CrawlState.shared.setMailSource(mailSourceDisk)
        let label = mailPassLabel(mailSourceDisk)
        logMailPass(label)
        writeState(jobID: jobID, state: "running", processed: 0, found: 0, window: label)

        let result = disk(request)
        let processed = result.rowsRead
        let found = result.recordsStaged
        func terminal(_ state: String, window: String?, cursor: BackfillCursor? = nil) -> DiskPassOutcome {
            let counters = terminalCounters(state: state, previousFailures: existingFailureCount(),
                                            previousSkipped: existingSkippedCount(), newSkips: 0)
            if let cursor {
                // the Apple Events retry cap and its gaps never outlive a
                // finished disk pass: it read every live row of the horizon
                writeState(jobID: jobID, state: state, processed: processed, found: found, window: window,
                           failures: counters.failures, skipped: counters.skipped, watermarkMs: started,
                           backfill: cursor, skips: BackfillSkips())
            } else {
                writeState(jobID: jobID, state: state, processed: processed, found: found, window: window,
                           failures: counters.failures, skipped: counters.skipped)
            }
            progress(state, processed, found)
            return .finished(state)
        }
        switch result.stopped {
        case nil:
            CrawlState.shared.tally(processedAdd: processed, foundAdd: found)
            logMailPass("mail pass: disk done rows=\(processed) staged=\(found) removed=\(result.removed) "
                        + "deferred=\(result.deferred)"
                        + (result.removalsAccepted ? " removals_accepted" : ""))
            // complete: an empty cursor writes none of the backfill keys, and
            // later writes copy none. Rows left to the next pass by the row
            // budget: a cursor that starts over at the pass's start, so the
            // status reads the backfill as pending and the indexer starts
            // the next pass without waiting for the watermark, and an Apple
            // Events pass that takes over walks the whole horizon as a
            // first crawl does. The watermark is stamped either way, so the
            // next disk pass keeps the snapshot and picks the rest up.
            let cursor = result.complete
                ? BackfillCursor(edgeMs: nil, complete: false)
                : BackfillCursor(edgeMs: started, complete: false)
            return terminal("done", window: nil, cursor: cursor)
        case .cancelled?:
            return terminal("cancelled", window: nil)
        case .writeFailed?:
            let why = mailPassLabel(mailSourceDisk, reason: MailDiskCrawlStop.writeFailed.token)
            logMailPass(why)
            return terminal("failed", window: why)
        case let stop?:
            logMailPass(mailPassLabel(mailSourceDisk, reason: stop.token))
            return .fellBack(stop)
        }
    }
}
