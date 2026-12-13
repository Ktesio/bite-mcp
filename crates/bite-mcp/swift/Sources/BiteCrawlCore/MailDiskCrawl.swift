// The disk pass of the Mail crawl (int-20h904): with `MailDisk.probe` ready
// and the account names resolved, one pass reads Mail's Envelope Index and
// `.emlx` files through the committed reader (`MailDiskReader`,
// `MailEmlxLocate`, `MailEmlx.parse`) and stages the same records the Apple
// Events crawl does, with the same (app, account, id) key, so the index's
// last-write-wins upsert treats both alike. No Apple Event is sent, Mail need
// not run and is never launched, and nothing of Mail's is written.
//
// One pass:
//  1. Ready check: the probe says `ready`, the mailboxes' account names
//     resolve from the Accounts database, and the live rows of the horizon
//     fit the snapshot (`maxSnapshotRows`). Otherwise a typed stop and
//     nothing is staged.
//  2. Sweep, in ROWID order and pages of `pageRows`: (ROWID, mailbox, read,
//     flagged, date_sent) of every live row (deleted = 0) whose date_sent is
//     within the horizon, one cheap SELECT per page. A row not in the
//     snapshot (new above the watermark, or unknown) or whose mailbox,
//     account, read or flagged differ from it is staged in full: subject,
//     sender, To recipients and the `.emlx` body (only from a file whose
//     headers prove it is the row's message, `MailEmlxLocate.fetch`; the
//     record's key stays the row id). A row whose body was
//     missing is re-read on later passes, at most `maxBodyRetries` times.
//     With bodies off (`storeBody: false`, `--no-body`) no file is read: a
//     row is staged title-only and marked as having used every retry, so
//     no later pass with bodies reads it again on its own unless the row
//     changes (a `--full` with bodies, which re-stages every row, brings
//     them all back); a changed row is staged title-only, its indexed body
//     dropped, where with bodies on a changed row whose file is missing is
//     held so its indexed body is not wiped.
//  3. Removals, in batches of their own after every record batch: a row in
//     the snapshot that the sweep did not see live is a removal record,
//     unless its date left the horizon (then it is dropped without one). A
//     moved message is a new ROWID plus a removal of the old. A live row
//     whose account no longer resolves is carried over as it was: neither
//     removed nor staged. When the removals look like a broken read rather
//     than the person's mail (more than `massRemovalMaxPercent` of a snapshot
//     of at least `massRemovalMinRows` rows, or no live row left at all) the
//     pass stops as `suspicious_removal` and stages none of them, unless
//     `suspiciousAcceptAfter` passes in a row already stopped on them (a
//     sidecar beside the snapshot counts them) or `--full` asked for a
//     rebuild: then the removals are staged.
//  4. The snapshot (and with it the watermark) is replaced atomically; a
//     snapshot that cannot be written is `snapshot_write_failed`.
// A read error, a failed write, a cancel, a snapshot over its limit or a
// suspicious removal stops the pass with a typed reason before step 4, so the
// snapshot and the watermark stay as they were and the next pass redoes the
// work (the upsert is idempotent).
//
// The upsert (bite-index store.rs `ingest`: merge_insert on (app, account,
// id), `when_matched_update_all`) replaces every column of a matched row,
// nulls included. Two consequences:
//  - A changed row whose body was indexed but cannot be read this pass is
//    not staged (it would replace the body with nothing); its old snapshot
//    entry is kept so the change is tried again next pass.
//  - `junk` is not read from disk: the envelope-v1 layout the reader checks
//    has no junk column on `messages` (Mail keeps junk levels on
//    `server_messages`, a table outside the checked layout whose values are
//    unverified), so a disk record leaves `junk` unset and the upsert
//    overwrites a junk flag the Apple Events crawl set with null; the index's
//    junk filter (`junk IS NOT NULL AND junk = v`) then matches such a row
//    for neither value. Known limitation, to revisit once a probe has read
//    the junk columns on a real Mac.
//
// Never a path, subject, address or name in an error, a stop or a count.
import Foundation
import SQLite3

/// Why a disk pass stopped before it finished. `token` is what the worker
/// reports when it falls back to Apple Events.
public enum MailDiskCrawlStop: String, Error, CaseIterable {
    // not ready: the pass staged nothing
    case noAccess = "no_access"
    case notFound = "not_found"
    case unknownSchema = "unknown_schema"
    case openFailed = "open_failed"
    case accountNamesUnavailable = "account_names_unavailable"
    /// More live rows in the horizon than the snapshot holds.
    case tooManyRows = "too_many_rows"
    /// The removals would wipe most of what the index knows: a broken read
    /// is likelier than the person deleting their mail. Nothing is removed.
    case suspiciousRemoval = "suspicious_removal"
    // mid-pass: batches already staged stand, the snapshot is not written
    case queryError = "query_error"
    /// A batch could not be staged: the crawl fails.
    case writeFailed = "write_failed"
    /// Every batch was staged but the snapshot could not be replaced: the
    /// worker falls back to Apple Events for the pass (nothing is lost, the
    /// next pass redoes the work from the old snapshot).
    case snapshotWriteFailed = "snapshot_write_failed"
    case cancelled

    public var token: String { rawValue }

    init(_ error: MailDiskReadError) {
        switch error {
        case .noAccess: self = .noAccess
        case .notFound: self = .notFound
        case .unknownSchema: self = .unknownSchema
        case .openFailed: self = .openFailed
        case .queryError: self = .queryError
        case .accountNamesUnavailable: self = .accountNamesUnavailable
        }
    }

    /// The probe's state as a stop; nil for `ready`.
    init?(_ state: MailDiskState) {
        switch state {
        case .ready: return nil
        case .noAccess: self = .noAccess
        case .notFound: self = .notFound
        case .unknownSchema: self = .unknownSchema
        }
    }
}

/// The newest message the index holds from disk.
public struct MailDiskWatermark: Equatable {
    public let rowid: Int64
    /// Its date sent, epoch ms.
    public let dateMs: Int64
}

public struct MailDiskCrawlResult: Equatable {
    /// Always `disk`: what `coverage.mail.source` reports for this pass.
    public let source = "disk"
    /// Live rows of the horizon the sweep read: the measure of the pass's work.
    public var rowsRead = 0
    /// Records staged (new, changed or re-read), removals not included.
    public var recordsStaged = 0
    /// Removal records staged.
    public var removed = 0
    /// Bodies that could not be read this pass (staged title-only when the
    /// index had no body for the row; held back when it had one).
    public var bodiesMissing = 0
    /// Changed rows not staged because their indexed body could not be read
    /// again: the change is tried at the next pass.
    public var held = 0
    /// Rows that needed staging and were left to a later pass by the row budget.
    public var deferred = 0
    /// Live rows whose mailbox belongs to no account the Accounts database names.
    public var unresolved = 0
    /// The removals looked like a mass removal and were staged anyway:
    /// asked for (`acceptRemovals`, `--full`) or after
    /// `MailDiskCrawl.suspiciousAcceptAfter` passes in a row stopped on them.
    public var removalsAccepted = false
    /// The watermark after the pass; the stored one when it stopped.
    public var watermark: MailDiskWatermark?
    /// Nil when the pass ran to its end (the snapshot was written).
    public var stopped: MailDiskCrawlStop?

    /// The pass ran to its end and left nothing for a later one.
    public var complete: Bool { stopped == nil && deferred == 0 }
}

/// Where a pass's batches go: at most `MailDiskCrawl.batchSize` records each,
/// removal records in batches of their own. False is a failed write.
public struct MailDiskCrawlSink {
    public var write: ([CrawlRecord]) -> Bool

    public init(write: @escaping ([CrawlRecord]) -> Bool) {
        self.write = write
    }

    /// The crawl's own staging: `<jobID>-<seq>.jsonl` in `staging`, the
    /// batch path every mirror writes through.
    public static func staging(_ staging: URL, jobID: String, seq: SeqCounter) -> MailDiskCrawlSink {
        MailDiskCrawlSink { Mirrors.write($0, staging: staging, jobID: jobID, seq: seq) }
    }
}

/// The plain-text body of one message, from its row id, what its row says of
/// it (the candidate file numbers and the facts its file must match) and its
/// mailbox url; a failure is the locator's or the parser's token.
public typealias MailDiskCrawlBody = (_ rowid: Int64, _ identity: MailEmlxIdentity, _ mailboxURL: String) -> Result<String, MailEmlxReadError>

public enum MailDiskCrawl {
    /// Rows the sweep reads per page (one read-only open of the database each).
    public static let pageRows = 1000
    /// Records per staged batch, as the Apple Events crawl flushes.
    public static let batchSize = 50
    /// The most rows a pass stages in full by default (the sweep always runs to its end).
    public static let defaultRowBudget = 250_000
    /// The most live rows of the horizon the snapshot tracks; more is `too_many_rows`.
    public static let maxSnapshotRows = 1_000_000
    /// How many passes read a missing body before it is left title-only.
    public static let maxBodyRetries: UInt8 = 5
    /// The mass-removal guard applies to a snapshot of at least this many rows.
    public static let massRemovalMinRows = 100
    /// More removals than this share of the snapshot, in percent, stops the pass.
    public static let massRemovalMaxPercent = 50
    /// Passes in a row that stopped as `suspicious_removal` after which the
    /// next one accepts the removals: a removal Mail keeps showing is the
    /// person's, not a broken read.
    public static let suspiciousAcceptAfter = 3
    /// The sidecar beside the snapshot counting those passes.
    public static let suspiciousName = "mail-disk-suspicious"
    /// Test seam: called each time the pass reads the Accounts database.
    static var onAccountsRead: (() -> Void)?
    /// The snapshot's file name in the data dir.
    public static let snapshotName = "mail-disk-snapshot.bin"

    public static func snapshotURL(dataDir: URL = MailCrawler.dataDir()) -> URL {
        dataDir.appendingPathComponent(snapshotName)
    }

    static func suspiciousURL(snapshot: URL) -> URL {
        snapshot.deletingLastPathComponent().appendingPathComponent(suspiciousName)
    }

    /// Consecutive passes that stopped as `suspicious_removal`: the sidecar
    /// holds 1 to 3 ASCII digits; missing, larger or anything else is 0.
    public static func suspiciousCount(snapshot: URL) -> Int {
        let url = suspiciousURL(snapshot: snapshot)
        guard let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
              let size = attrs[.size] as? Int, (1...3).contains(size),
              let data = try? Data(contentsOf: url), data.allSatisfy({ (0x30...0x39).contains($0) }),
              let n = Int(String(decoding: data, as: UTF8.self)) else { return 0 }
        return n
    }

    /// 0 removes the sidecar; anything else replaces it atomically, born
    /// 0600, capped at 999. A failed write leaves it as it was.
    public static func setSuspiciousCount(_ n: Int, snapshot: URL) {
        let url = suspiciousURL(snapshot: snapshot)
        guard n > 0 else {
            try? FileManager.default.removeItem(at: url)
            return
        }
        let tmp = url.deletingLastPathComponent()
            .appendingPathComponent("\(suspiciousName).\(ProcessInfo.processInfo.globallyUniqueString).tmp")
        guard FileManager.default.createFile(atPath: tmp.path, contents: Data(String(min(n, 999)).utf8),
                                             attributes: [.posixPermissions: 0o600]) else { return }
        if !MailCrawler.atomicReplace(tmp: tmp, dst: url) { try? FileManager.default.removeItem(at: tmp) }
    }

    /// Bodies read from Mail's files: the `.emlx` that
    /// `MailEmlxLocate.fetch` proves is the row's message (the same check
    /// `mail.disk_message_get` makes), served by
    /// `MailEmlxLocate.message(_:partial:)` (a partial file that does not
    /// hold the text is `partial`), its plain text. Each message's file
    /// stage, every candidate read included, is bounded by
    /// `MailEmlxLocate.fileDeadlineMs`.
    public static func fileBodies(source: MailDiskReadSource,
                                  layout: MailEmlxLayout = .standard) -> MailDiskCrawlBody {
        var root: Result<String, MailEmlxReadError>?
        return { _, identity, url in
            if root == nil {
                switch MailDisk.locate(home: source.home) {
                case .success(let found): root = .success(found.folder)
                case .failure(.noAccess): root = .failure(.noAccess)
                case .failure: root = .failure(.notFound)
                }
            }
            let base: String
            switch root {
            case .some(.success(let r)): base = r
            case .some(.failure(let e)): return .failure(e)
            case .none: return .failure(.notFound)
            }
            let fetched = MailDisk.within(ms: MailEmlxLocate.fileDeadlineMs) {
                MailEmlxLocate.fetch(identity: identity, mailboxURL: url, root: base, layout: layout)
            }
            switch fetched {
            case .none: return .failure(.unreadable)
            case .some(.failure(let e)): return .failure(e)
            case .some(.success(let (data, _, partial))):
                do { return .success(try MailEmlxLocate.message(data, partial: partial).body) } catch let e as MailEmlxReadError {
                    return .failure(e)
                } catch {
                    return .failure(.malformed)
                }
            }
        }
    }

    /// One disk pass; see the file's header. `probe` defaults to
    /// `MailDisk.probe` over `source`, `body` to `fileBodies(source:)`,
    /// `nowMs` to the wall clock (the horizon is counted back from it).
    /// `progress` hears (rowsRead, recordsStaged) after each page: counts only.
    /// `restageAll` (`--full` over a kept snapshot) stages every live row
    /// again while removals are still found against the snapshot;
    /// `acceptRemovals` (`--full` too) stages a mass removal at once instead
    /// of stopping as `suspicious_removal`, as the pass does by itself after
    /// `suspiciousAcceptAfter` such stops in a row (counted in the sidecar
    /// beside the snapshot, reset by a pass that writes its snapshot).
    /// `storeBody` false (`--no-body`) reads no message file and queues no
    /// body retry (see the file's header).
    public static func run(source: MailDiskReadSource = MailDiskReadSource(),
                           probe: (() -> MailDiskState)? = nil,
                           body: MailDiskCrawlBody? = nil,
                           nowMs: () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) },
                           horizonDays: Int = MailCrawler.fullCrawlHorizonDays,
                           snapshot snapshotURL: URL,
                           sink: MailDiskCrawlSink,
                           rowBudget: Int = MailDiskCrawl.defaultRowBudget,
                           pageRows: Int = MailDiskCrawl.pageRows,
                           snapshotLimit: Int = MailDiskCrawl.maxSnapshotRows,
                           restageAll: Bool = false,
                           acceptRemovals: Bool = false,
                           storeBody: Bool = true,
                           isCancelled: () -> Bool = { false },
                           progress: (Int, Int) -> Void = { _, _ in }) -> MailDiskCrawlResult {
        let previous = MailDiskSnapshot.load(snapshotURL)
        var result = MailDiskCrawlResult()
        result.watermark = previous?.watermark
        func stop(_ why: MailDiskCrawlStop) -> MailDiskCrawlResult {
            var r = result
            r.stopped = why
            r.watermark = previous?.watermark
            return r
        }

        let state = (probe ?? {
            MailDisk.probe(home: source.home, schema: false, mailRunning: source.mailRunning,
                           deadlineMs: source.deadlineMs, clock: source.clock).state
        })()
        if let notReady = MailDiskCrawlStop(state) { return stop(notReady) }

        let horizonSec = (nowMs() - Int64(horizonDays) * MailCrawler.dayMs) / 1000
        let reader = MailDiskReader(source: source)
        var names: [String: String] = [:]   // account id -> name
        var boxes: [Int64: Box] = [:]
        var asked: Set<String> = []          // account ids already looked up this pass
        var unresolvableBoxes: Set<Int64> = [] // mailboxes of accounts the database does not name
        do {
            let ready = try reader.withEnvelope { db, budget -> (names: [String: String], boxes: [Int64: Box], live: Int, asked: Set<String>, unresolvable: Set<Int64>) in
                let rows = try mailboxRows(db)
                onAccountsRead?()
                let resolved = try reader.accountNames(Set(rows.map { $0.account }), budget: budget)
                    .mapValues { $0.name }
                if !rows.isEmpty && resolved.isEmpty { throw MailDiskReadError.accountNamesUnavailable }
                return (resolved, boxesOf(rows, resolved), try liveCount(db, horizonSec: horizonSec),
                        Set(rows.map { $0.account }), unresolvable(rows, resolved))
            }
            if ready.live > snapshotLimit { return stop(.tooManyRows) }
            names = ready.names
            boxes = ready.boxes
            asked = ready.asked
            unresolvableBoxes = ready.unresolvable
        } catch let error as MailDiskReadError {
            return stop(MailDiskCrawlStop(error))
        } catch {
            return stop(.queryError)
        }

        let readBody = body ?? fileBodies(source: source)
        let old = previous?.rows ?? [:]
        var next: [Int64: MailDiskSnapshot.Row] = [:]
        var pending: [CrawlRecord] = []
        var renamed: [CrawlRecord] = []   // removals of keys an account rename replaced
        var staged = 0   // rows read in full, against the budget
        var cursor: Int64 = 0
        let page = max(1, pageRows)

        func flush() -> Bool {
            guard !pending.isEmpty else { return true }
            let batch = pending
            pending = []
            return sink.write(batch)
        }

        while true {
            if isCancelled() { return stop(.cancelled) }
            let read: PageRead
            do {
                read = try reader.withEnvelope { db, budget in
                    try readPage(db, budget, reader: reader, after: cursor, limit: page, horizonSec: horizonSec,
                                 names: names, boxes: boxes, asked: asked, unresolvable: unresolvableBoxes,
                                 old: old, budgetLeft: max(0, rowBudget - staged), restageAll: restageAll,
                                 storeBody: storeBody)
                }
            } catch let error as MailDiskReadError {
                return stop(MailDiskCrawlStop(error))
            } catch {
                return stop(.queryError)
            }
            names = read.names
            boxes = read.boxes
            asked = read.asked
            unresolvableBoxes = read.unresolvable
            if read.sweep.isEmpty { break }
            result.rowsRead += read.sweep.count

            for row in read.sweep {
                let was = old[row.rowid]
                guard let box = boxes[row.mailbox] else {
                    // still live, its account just not named now: carried over, never removed
                    result.unresolved += 1
                    if let was { next[row.rowid] = was }
                    continue
                }
                let current = MailDiskSnapshot.Row(mailbox: row.mailbox, dateSec: row.dateSec, account: box.account,
                                                   read: row.read, flagged: row.flagged, bodyTries: 0)
                guard let why = needs(current, was, restageAll: restageAll, storeBody: storeBody) else {
                    next[row.rowid] = was
                    continue
                }
                guard let full = read.full[row.rowid] else {
                    // over the budget: left for a later pass, as the snapshot knew it
                    result.deferred += 1
                    if let was { next[row.rowid] = was }
                    continue
                }
                if isCancelled() { return stop(.cancelled) }
                staged += 1
                var entry = current
                let content: String?
                let identity = MailEmlxIdentity(rowid: row.rowid, remoteID: row.remoteID, dateSent: row.dateSec,
                                                sender: full.address, messageID: full.messageID, subject: full.title)
                switch storeBody ? readBody(row.rowid, identity, box.url) : .failure(.missing) {
                case .success(let text): content = text
                case .failure:
                    content = nil
                    if storeBody { result.bodiesMissing += 1 }
                    if storeBody, let was, was.bodyTries == 0 {
                        // the index holds this row's body and the upsert would
                        // replace it with nothing: hold the change for the next pass.
                        // With bodies off it is staged title-only instead: the
                        // body is meant to go, and ingest drops it anyway.
                        next[row.rowid] = was
                        result.held += 1
                        continue
                    }
                    // bodies off: every retry spent, so a later pass does not
                    // read the body back by itself (asm-zzzgf9)
                    entry.bodyTries = storeBody ? min((was?.bodyTries ?? 0) + 1, maxBodyRetries) : maxBodyRetries
                }
                next[row.rowid] = entry
                // only the body was wanted and it is still not there: nothing new to stage
                if why == .bodyRetry && content == nil { continue }
                if let was, was.account != box.account {
                    // a renamed account changes the key: the old one goes, after the records
                    renamed.append(.removal(app: "mail", account: was.account, id: String(row.rowid)))
                }
                pending.append(record(row: row, full: full, box: box, content: content,
                                      recipients: read.recipients[row.rowid] ?? []))
                result.recordsStaged += 1
                if pending.count >= batchSize && !flush() { return stop(.writeFailed) }
            }
            progress(result.rowsRead, result.recordsStaged)
            guard let last = read.sweep.last, read.sweep.count >= page else { break }
            cursor = last.rowid
        }
        if !flush() { return stop(.writeFailed) }

        // removals: known before, not live now, still inside the horizon
        let vanished = old.keys.sorted().filter { next[$0] == nil && old[$0]!.dateSec >= horizonSec }
        if old.count >= massRemovalMinRows
            && (next.isEmpty || vanished.count * 100 > old.count * massRemovalMaxPercent) {
            let stops = suspiciousCount(snapshot: snapshotURL)
            if !acceptRemovals && stops < suspiciousAcceptAfter {
                setSuspiciousCount(stops + 1, snapshot: snapshotURL)
                return stop(.suspiciousRemoval)
            }
            result.removalsAccepted = true
        }
        if next.count > snapshotLimit { return stop(.tooManyRows) }
        for removal in renamed + vanished.map({ CrawlRecord.removal(app: "mail", account: old[$0]!.account, id: String($0)) }) {
            if isCancelled() { return stop(.cancelled) }
            pending.append(removal)
            result.removed += 1
            if pending.count >= batchSize && !flush() { return stop(.writeFailed) }
        }
        if !flush() { return stop(.writeFailed) }

        let top = next.max { $0.key < $1.key }
        let snapshot = MailDiskSnapshot(
            watermark: top.map { MailDiskWatermark(rowid: $0.key, dateMs: $0.value.dateSec * 1000) },
            rows: next)
        guard snapshot.write(to: snapshotURL) else { return stop(.snapshotWriteFailed) }
        setSuspiciousCount(0, snapshot: snapshotURL)
        result.watermark = snapshot.watermark
        return result
    }

    // ── one page ──

    struct Box: Equatable {
        let account: String   // the account's name
        let container: String // the mailbox's last decoded path component
        let url: String
    }

    struct MailboxRow {
        let rowid: Int64
        let account: String   // the account id in the url
        let name: String
        let url: String
    }

    struct SweepRow {
        let rowid: Int64
        let mailbox: Int64
        let read: Bool
        let flagged: Bool
        let dateSec: Int64
        /// `messages.remote_id`, 0 when NULL.
        let remoteID: Int64
    }

    struct FullRow {
        let title: String
        let sender: String
        /// The sender's bare address, for matching the message's file; nil when none.
        let address: String?
        /// The stored Message-ID (`MailDiskReader.hasStoredMessageID`); nil when none.
        let messageID: String?
    }

    struct PageRead {
        let sweep: [SweepRow]
        /// The rows to stage (within the budget), keyed by ROWID.
        let full: [Int64: FullRow]
        let recipients: [Int64: [String]]
        let names: [String: String]
        let boxes: [Int64: Box]
        let asked: Set<String>
        let unresolvable: Set<Int64>
    }

    enum Need { case unknown, changed, bodyRetry }

    /// Why a live row is staged, or nil when the snapshot already has it as it is.
    /// `restageAll` makes every known row changed; with bodies off
    /// (`storeBody` false) a missing body is never a reason.
    static func needs(_ now: MailDiskSnapshot.Row, _ was: MailDiskSnapshot.Row?, restageAll: Bool = false,
                      storeBody: Bool = true) -> Need? {
        guard let was else { return .unknown }
        if restageAll { return .changed }
        if was.mailbox != now.mailbox || was.account != now.account || was.read != now.read
            || was.flagged != now.flagged { return .changed }
        if storeBody && was.bodyTries > 0 && was.bodyTries < maxBodyRetries { return .bodyRetry }
        return nil
    }

    static func unresolvable(_ rows: [MailboxRow], _ names: [String: String]) -> Set<Int64> {
        Set(rows.filter { names[$0.account] == nil }.map { $0.rowid })
    }

    static func boxesOf(_ rows: [MailboxRow], _ names: [String: String]) -> [Int64: Box] {
        var out: [Int64: Box] = [:]
        for row in rows {
            guard let name = names[row.account] else { continue }
            out[row.rowid] = Box(account: name, container: row.name, url: row.url)
        }
        return out
    }

    /// Reads only; the caller applies what it returns (the reader may run
    /// this twice when Mail starts during the read).
    static func readPage(_ db: OpaquePointer, _ budget: MailDiskBudget, reader: MailDiskReader, after: Int64,
                         limit: Int, horizonSec: Int64, names: [String: String], boxes: [Int64: Box],
                         asked: Set<String>, unresolvable: Set<Int64>,
                         old: [Int64: MailDiskSnapshot.Row], budgetLeft: Int,
                         restageAll: Bool = false, storeBody: Bool = true) throws -> PageRead {
        let sweep = try sweepRows(db, after: after, limit: limit, horizonSec: horizonSec)
        var names = names
        var boxes = boxes
        var asked = asked
        var unresolvable = unresolvable
        if sweep.contains(where: { boxes[$0.mailbox] == nil && !unresolvable.contains($0.mailbox) }) {
            // a mailbox this pass has not met: read the list again, and the
            // names of accounts not yet asked for (each account once a pass)
            let rows = try mailboxRows(db)
            let unknown = Set(rows.map { $0.account }).subtracting(asked)
            if !unknown.isEmpty {
                onAccountsRead?()
                for (id, row) in try reader.accountNames(unknown, budget: budget) { names[id] = row.name }
                asked.formUnion(unknown)
            }
            boxes = boxesOf(rows, names)
            unresolvable = Self.unresolvable(rows, names)
        }
        var wanted: [Int64] = []
        for row in sweep where wanted.count < budgetLeft {
            guard let box = boxes[row.mailbox] else { continue }
            let now = MailDiskSnapshot.Row(mailbox: row.mailbox, dateSec: row.dateSec, account: box.account,
                                           read: row.read, flagged: row.flagged, bodyTries: 0)
            if needs(now, old[row.rowid], restageAll: restageAll, storeBody: storeBody) != nil { wanted.append(row.rowid) }
        }
        let full = try fullRows(db, wanted, storedID: wanted.isEmpty ? false : MailDiskReader.hasStoredMessageID(db))
        let recipients = try reader.toRecipients(db, wanted)
        return PageRead(sweep: sweep, full: full, recipients: recipients, names: names, boxes: boxes,
                        asked: asked, unresolvable: unresolvable)
    }

    static func record(row: SweepRow, full: FullRow, box: Box, content: String?, recipients: [String]) -> CrawlRecord {
        let sent = row.dateSec * 1000
        let rec = CrawlRecord(app: "mail", id: String(row.rowid), account: box.account, container: box.container,
                              title: full.title, content: content,
                              participants: full.sender.isEmpty ? nil : full.sender,
                              start_ms: sent, end_ms: nil, updated_ms: sent,
                              read: row.read, flagged: row.flagged, junk: nil,
                              completed: nil, priority: nil, props: nil)
        return MailCrawler.applyRecipients([rec], recipients: [rec.id: recipients])[0]
    }

    // ── queries (every value bound) ──

    static func mailboxRows(_ db: OpaquePointer) throws -> [MailboxRow] {
        var out: [MailboxRow] = []
        try each(db, "SELECT ROWID, url FROM mailboxes ORDER BY ROWID", []) { stmt in
            guard let url = text(stmt, 1), let parts = MailDiskReader.split(url: url) else { return }
            out.append(MailboxRow(rowid: sqlite3_column_int64(stmt, 0), account: parts.account,
                                  name: parts.name, url: url))
        }
        return out
    }

    static let liveInHorizon = "m.deleted = 0 AND m.date_sent > 0 AND m.date_sent >= ?"

    static func liveCount(_ db: OpaquePointer, horizonSec: Int64) throws -> Int {
        var count = 0
        try each(db, "SELECT COUNT(*) FROM messages m WHERE \(liveInHorizon)", [horizonSec]) { stmt in
            count = Int(sqlite3_column_int64(stmt, 0))
        }
        return count
    }

    static func sweepRows(_ db: OpaquePointer, after: Int64, limit: Int, horizonSec: Int64) throws -> [SweepRow] {
        var out: [SweepRow] = []
        let sql = "SELECT m.ROWID, m.mailbox, m.read, m.flagged, m.date_sent, m.remote_id FROM messages m "
            + "WHERE m.ROWID > ? AND \(liveInHorizon) ORDER BY m.ROWID LIMIT ?"
        try each(db, sql, [after, horizonSec, Int64(limit)]) { stmt in
            out.append(SweepRow(rowid: sqlite3_column_int64(stmt, 0), mailbox: sqlite3_column_int64(stmt, 1),
                                read: sqlite3_column_int64(stmt, 2) != 0, flagged: sqlite3_column_int64(stmt, 3) != 0,
                                dateSec: sqlite3_column_int64(stmt, 4),
                                remoteID: sqlite3_column_int64(stmt, 5)))
        }
        return out
    }

    /// Subject (prefix and all) and sender ("Name <address>" or the
    /// address), each at most `MailDiskReader.maxText` characters, as the
    /// reader's search gives them; and for matching the message's file, the
    /// sender's bare address and, with `storedID`, the stored Message-ID.
    static func fullRows(_ db: OpaquePointer, _ ids: [Int64], storedID: Bool = false) throws -> [Int64: FullRow] {
        guard !ids.isEmpty else { return [:] }
        var out: [Int64: FullRow] = [:]
        let sql = "SELECT m.ROWID, \(MailDiskReader.subjectExpr), a.address, a.comment"
            + (storedID ? ", g.message_id_header" : "") + " FROM messages m "
            + "LEFT JOIN subjects s ON s.ROWID = m.subject LEFT JOIN addresses a ON a.ROWID = m.sender "
            + (storedID ? "LEFT JOIN message_global_data g ON g.ROWID = m.global_message_id " : "")
            + "WHERE m.ROWID IN (" + Array(repeating: "?", count: ids.count).joined(separator: ",") + ")"
        try each(db, sql, ids) { stmt in
            let address = text(stmt, 2) ?? ""
            let comment = text(stmt, 3) ?? ""
            out[sqlite3_column_int64(stmt, 0)] = FullRow(
                title: String((text(stmt, 1) ?? "").prefix(MailDiskReader.maxText)),
                sender: String((comment.isEmpty ? address : "\(comment) <\(address)>").prefix(MailDiskReader.maxText)),
                address: text(stmt, 2), messageID: storedID ? text(stmt, 4) : nil)
        }
        return out
    }

    /// Runs `sql` with integer parameters, calling `row` for each result row.
    static func each(_ db: OpaquePointer, _ sql: String, _ values: [Int64], _ row: (OpaquePointer?) -> Void) throws {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
        for (i, v) in values.enumerated() where sqlite3_bind_int64(stmt, Int32(i + 1), v) != SQLITE_OK {
            throw MailDiskReadError.queryError
        }
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { return }
            guard rc == SQLITE_ROW else { throw MailDiskReadError.queryError }
            row(stmt)
        }
    }

    static func text(_ stmt: OpaquePointer?, _ column: Int32) -> String? {
        guard sqlite3_column_type(stmt, column) != SQLITE_NULL, let ptr = sqlite3_column_text(stmt, column) else { return nil }
        return String(cString: ptr)
    }
}

/// What the last finished pass knew of each live row of the horizon, kept in
/// the data dir (0600, replaced atomically) to find changed and removed
/// messages. Binary, little-endian:
///   "BMDS", version (1), 3 zero bytes;
///   watermark rowid (Int64, 0 = none), watermark date ms (Int64);
///   account-name count (UInt32), each name as UInt32 byte length + UTF-8;
///   row count (UInt32), each row: rowid (Int64), mailbox rowid (Int64),
///   date sent seconds (Int64), account index (UInt32), flags (UInt8: bit 0
///   read, bit 1 flagged, bits 2-4 body tries);
///   FNV-1a 64 of every byte before it (UInt64).
/// Missing, short, long, of another version or failing its checksum is no
/// snapshot: the pass starts over.
struct MailDiskSnapshot: Equatable {
    struct Row: Equatable {
        var mailbox: Int64
        var dateSec: Int64
        /// The account's name: a removal names it after the mailbox is gone.
        var account: String
        var read: Bool
        var flagged: Bool
        /// Passes that found the body missing; 0 when it was read.
        var bodyTries: UInt8
    }

    var watermark: MailDiskWatermark?
    var rows: [Int64: Row]

    static let magic: [UInt8] = Array("BMDS".utf8)
    static let version: UInt8 = 1
    static let rowBytes = 29
    static let maxNameBytes = 4096
    /// The largest file a load reads.
    static var maxBytes: Int {
        16 + 16 + 4 + 4 + MailDiskCrawl.maxSnapshotRows * rowBytes + 8 + 4096 * (4 + maxNameBytes)
    }

    func encoded() -> Data {
        var out: [UInt8] = Self.magic + [Self.version, 0, 0, 0]
        func put<T: FixedWidthInteger>(_ v: T) { withUnsafeBytes(of: v.littleEndian) { out.append(contentsOf: $0) } }
        put(watermark?.rowid ?? 0)
        put(watermark?.dateMs ?? 0)
        let accounts = Array(Set(rows.values.map { $0.account })).sorted()
        let index = Dictionary(uniqueKeysWithValues: accounts.enumerated().map { ($1, UInt32($0)) })
        put(UInt32(accounts.count))
        for name in accounts {
            let bytes = Array(name.utf8.prefix(Self.maxNameBytes))
            put(UInt32(bytes.count))
            out.append(contentsOf: bytes)
        }
        put(UInt32(rows.count))
        for (rowid, row) in rows.sorted(by: { $0.key < $1.key }) {
            put(rowid)
            put(row.mailbox)
            put(row.dateSec)
            put(index[row.account] ?? 0)
            out.append((row.read ? 1 : 0) | (row.flagged ? 2 : 0) | ((min(row.bodyTries, 7) & 7) << 2))
        }
        put(Self.fnv(out[...]))
        return Data(out)
    }

    static func decode(_ data: Data) -> MailDiskSnapshot? {
        let bytes = [UInt8](data)
        guard bytes.count >= 8 + 16 + 4 + 4 + 8, bytes.count <= maxBytes,
              Array(bytes[0..<4]) == magic, bytes[4] == version else { return nil }
        let body = bytes[0..<(bytes.count - 8)]
        var at = 0
        func take<T: FixedWidthInteger>(_: T.Type, from: [UInt8]) -> T? {
            let n = MemoryLayout<T>.size
            guard at + n <= from.count else { return nil }
            var v: T = 0
            for i in 0..<n { v |= T(truncatingIfNeeded: from[at + i]) << (8 * i) }
            at += n
            return v
        }
        at = bytes.count - 8
        guard let sum = take(UInt64.self, from: bytes), sum == fnv(body) else { return nil }
        let content = Array(body)
        at = 8
        guard let wmRow = take(Int64.self, from: content), let wmDate = take(Int64.self, from: content),
              let nameCount = take(UInt32.self, from: content), Int(nameCount) <= 4096 else { return nil }
        var accounts: [String] = []
        for _ in 0..<Int(nameCount) {
            guard let len = take(UInt32.self, from: content), Int(len) <= maxNameBytes,
                  at + Int(len) <= content.count else { return nil }
            accounts.append(String(decoding: content[at..<(at + Int(len))], as: UTF8.self))
            at += Int(len)
        }
        guard let rowCount = take(UInt32.self, from: content), Int(rowCount) <= MailDiskCrawl.maxSnapshotRows,
              content.count - at == Int(rowCount) * rowBytes else { return nil }
        var rows: [Int64: Row] = [:]
        rows.reserveCapacity(Int(rowCount))
        for _ in 0..<Int(rowCount) {
            guard let rowid = take(Int64.self, from: content), let mailbox = take(Int64.self, from: content),
                  let date = take(Int64.self, from: content), let acct = take(UInt32.self, from: content),
                  Int(acct) < accounts.count, let flags = take(UInt8.self, from: content) else { return nil }
            rows[rowid] = Row(mailbox: mailbox, dateSec: date, account: accounts[Int(acct)],
                              read: flags & 1 != 0, flagged: flags & 2 != 0, bodyTries: (flags >> 2) & 7)
        }
        let watermark = wmRow > 0 ? MailDiskWatermark(rowid: wmRow, dateMs: wmDate) : nil
        return MailDiskSnapshot(watermark: watermark, rows: rows)
    }

    /// Nil when missing or unreadable: the pass starts over.
    static func load(_ url: URL) -> MailDiskSnapshot? {
        guard let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
              let size = attrs[.size] as? Int, size <= maxBytes,
              let data = try? Data(contentsOf: url) else { return nil }
        return decode(data)
    }

    /// Born 0600 under a unique name, then moved over the old file.
    func write(to url: URL) -> Bool {
        let dir = url.deletingLastPathComponent()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                 attributes: [.posixPermissions: 0o700])
        let tmp = dir.appendingPathComponent("\(url.lastPathComponent).\(ProcessInfo.processInfo.globallyUniqueString).tmp")
        guard FileManager.default.createFile(atPath: tmp.path, contents: encoded(),
                                             attributes: [.posixPermissions: 0o600]) else { return false }
        guard MailCrawler.atomicReplace(tmp: tmp, dst: url) else {
            try? FileManager.default.removeItem(at: tmp)
            return false
        }
        return true
    }

    static func fnv(_ bytes: ArraySlice<UInt8>) -> UInt64 {
        var h: UInt64 = 0xcbf2_9ce4_8422_2325
        for b in bytes {
            h ^= UInt64(b)
            h = h &* 0x0000_0100_0000_01b3
        }
        return h
    }
}
