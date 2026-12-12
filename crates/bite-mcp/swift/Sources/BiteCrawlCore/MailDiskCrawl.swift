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
//     sender, To recipients and the `.emlx` body. A row whose body was
//     missing is re-read on later passes, at most `maxBodyRetries` times.
//  3. Removals: a row in the snapshot that the sweep did not see live is a
//     removal record, unless its date left the horizon (then it is dropped
//     without one). A moved message is a new ROWID plus a removal of the old.
//  4. The snapshot (and with it the watermark) is replaced atomically.
// A read error, a failed write or a cancel stops the pass with a typed
// reason before step 4, so the snapshot and the watermark stay as they were
// and the next pass redoes the work (the upsert is idempotent).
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
    // mid-pass: batches already staged stand, the snapshot is not written
    case queryError = "query_error"
    case writeFailed = "write_failed"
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
    /// Rows staged with their title and sender only, the body not readable.
    public var bodiesMissing = 0
    /// Rows that needed staging and were left to a later pass by the row budget.
    public var deferred = 0
    /// Live rows whose mailbox belongs to no account the Accounts database names.
    public var unresolved = 0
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

/// The plain-text body of one message, from its row id and its mailbox url;
/// a failure is the locator's or the parser's token.
public typealias MailDiskCrawlBody = (_ rowid: Int64, _ mailboxURL: String) -> Result<String, MailEmlxReadError>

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
    /// The snapshot's file name in the data dir.
    public static let snapshotName = "mail-disk-snapshot.bin"

    public static func snapshotURL(dataDir: URL = MailCrawler.dataDir()) -> URL {
        dataDir.appendingPathComponent(snapshotName)
    }

    /// Bodies read from Mail's files: the `.emlx` found by the locator (a
    /// partial file is `partial`), parsed, its plain text. Each file read is
    /// bounded by `MailEmlxLocate.fileDeadlineMs`.
    public static func fileBodies(source: MailDiskReadSource, layout: MailEmlxLayout = .standard,
                                  bounds: MailEmlxSearchBounds = .standard) -> MailDiskCrawlBody {
        var root: Result<String, MailEmlxReadError>?
        let clock = source.clock
        return { rowid, url in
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
                MailEmlxLocate.fetch(rowid: rowid, mailboxURL: url, root: base, layout: layout, bounds: bounds,
                                     budget: MailDiskBudget(ms: MailEmlxLocate.fileDeadlineMs, clock: clock))
            }
            switch fetched {
            case .none: return .failure(.unreadable)
            case .some(.failure(let e)): return .failure(e)
            case .some(.success(let (data, _))):
                do { return .success(try MailEmlx.parse(data).body) } catch let e as MailEmlxError {
                    return .failure(MailEmlxReadError(e))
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
    public static func run(source: MailDiskReadSource = MailDiskReadSource(),
                           probe: (() -> MailDiskState)? = nil,
                           body: MailDiskCrawlBody? = nil,
                           nowMs: () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) },
                           horizonDays: Int = MailCrawler.fullCrawlHorizonDays,
                           snapshot snapshotURL: URL,
                           sink: MailDiskCrawlSink,
                           rowBudget: Int = MailDiskCrawl.defaultRowBudget,
                           pageRows: Int = MailDiskCrawl.pageRows,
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
        do {
            let ready = try reader.withEnvelope { db, budget -> (names: [String: String], boxes: [Int64: Box], live: Int) in
                let rows = try mailboxRows(db)
                let resolved = try reader.accountNames(Set(rows.map { $0.account }), budget: budget)
                    .mapValues { $0.name }
                if !rows.isEmpty && resolved.isEmpty { throw MailDiskReadError.accountNamesUnavailable }
                return (resolved, boxesOf(rows, resolved), try liveCount(db, horizonSec: horizonSec))
            }
            if ready.live > maxSnapshotRows { return stop(.tooManyRows) }
            names = ready.names
            boxes = ready.boxes
        } catch let error as MailDiskReadError {
            return stop(MailDiskCrawlStop(error))
        } catch {
            return stop(.queryError)
        }

        let readBody = body ?? fileBodies(source: source)
        let old = previous?.rows ?? [:]
        var next: [Int64: MailDiskSnapshot.Row] = [:]
        var pending: [CrawlRecord] = []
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
                                 names: names, boxes: boxes, old: old, budgetLeft: max(0, rowBudget - staged))
                }
            } catch let error as MailDiskReadError {
                return stop(MailDiskCrawlStop(error))
            } catch {
                return stop(.queryError)
            }
            names = read.names
            boxes = read.boxes
            if read.sweep.isEmpty { break }
            result.rowsRead += read.sweep.count

            for row in read.sweep {
                guard let box = boxes[row.mailbox] else { result.unresolved += 1; continue }
                let was = old[row.rowid]
                let current = MailDiskSnapshot.Row(mailbox: row.mailbox, dateSec: row.dateSec, account: box.account,
                                                   read: row.read, flagged: row.flagged, bodyTries: 0)
                guard let why = needs(current, was) else { next[row.rowid] = was; continue }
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
                switch readBody(row.rowid, box.url) {
                case .success(let text): content = text
                case .failure:
                    content = nil
                    result.bodiesMissing += 1
                    entry.bodyTries = min((was?.bodyTries ?? 0) + 1, maxBodyRetries)
                }
                next[row.rowid] = entry
                // only the body was wanted and it is still not there: nothing new to stage
                if why == .bodyRetry && content == nil { continue }
                if let was, was.account != box.account {
                    // a renamed account changes the key: the old one goes
                    pending.append(.removal(app: "mail", account: was.account, id: String(row.rowid)))
                    result.removed += 1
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
        for (rowid, was) in old.sorted(by: { $0.key < $1.key }) where next[rowid] == nil {
            guard was.dateSec >= horizonSec else { continue }
            if isCancelled() { return stop(.cancelled) }
            pending.append(.removal(app: "mail", account: was.account, id: String(rowid)))
            result.removed += 1
            if pending.count >= batchSize && !flush() { return stop(.writeFailed) }
        }
        if !flush() { return stop(.writeFailed) }

        let top = next.max { $0.key < $1.key }
        let snapshot = MailDiskSnapshot(
            watermark: top.map { MailDiskWatermark(rowid: $0.key, dateMs: $0.value.dateSec * 1000) },
            rows: next)
        guard snapshot.write(to: snapshotURL) else { return stop(.writeFailed) }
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
    }

    struct FullRow {
        let title: String
        let sender: String
    }

    struct PageRead {
        let sweep: [SweepRow]
        /// The rows to stage (within the budget), keyed by ROWID.
        let full: [Int64: FullRow]
        let recipients: [Int64: [String]]
        let names: [String: String]
        let boxes: [Int64: Box]
    }

    enum Need { case unknown, changed, bodyRetry }

    /// Why a live row is staged, or nil when the snapshot already has it as it is.
    static func needs(_ now: MailDiskSnapshot.Row, _ was: MailDiskSnapshot.Row?) -> Need? {
        guard let was else { return .unknown }
        if was.mailbox != now.mailbox || was.account != now.account || was.read != now.read
            || was.flagged != now.flagged { return .changed }
        if was.bodyTries > 0 && was.bodyTries < maxBodyRetries { return .bodyRetry }
        return nil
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
                         old: [Int64: MailDiskSnapshot.Row], budgetLeft: Int) throws -> PageRead {
        let sweep = try sweepRows(db, after: after, limit: limit, horizonSec: horizonSec)
        var names = names
        var boxes = boxes
        if sweep.contains(where: { boxes[$0.mailbox] == nil }) {
            // a mailbox this pass has not met: read the list again, and the
            // names of accounts not yet asked for
            let rows = try mailboxRows(db)
            let unknown = Set(rows.map { $0.account }).subtracting(names.keys)
            if !unknown.isEmpty {
                for (id, row) in try reader.accountNames(unknown, budget: budget) { names[id] = row.name }
            }
            boxes = boxesOf(rows, names)
        }
        var wanted: [Int64] = []
        for row in sweep where wanted.count < budgetLeft {
            guard let box = boxes[row.mailbox] else { continue }
            let now = MailDiskSnapshot.Row(mailbox: row.mailbox, dateSec: row.dateSec, account: box.account,
                                           read: row.read, flagged: row.flagged, bodyTries: 0)
            if needs(now, old[row.rowid]) != nil { wanted.append(row.rowid) }
        }
        let full = try fullRows(db, wanted)
        let recipients = try reader.toRecipients(db, wanted)
        return PageRead(sweep: sweep, full: full, recipients: recipients, names: names, boxes: boxes)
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
        let sql = "SELECT m.ROWID, m.mailbox, m.read, m.flagged, m.date_sent FROM messages m "
            + "WHERE m.ROWID > ? AND \(liveInHorizon) ORDER BY m.ROWID LIMIT ?"
        try each(db, sql, [after, horizonSec, Int64(limit)]) { stmt in
            out.append(SweepRow(rowid: sqlite3_column_int64(stmt, 0), mailbox: sqlite3_column_int64(stmt, 1),
                                read: sqlite3_column_int64(stmt, 2) != 0, flagged: sqlite3_column_int64(stmt, 3) != 0,
                                dateSec: sqlite3_column_int64(stmt, 4)))
        }
        return out
    }

    /// Subject (prefix and all) and sender ("Name <address>" or the
    /// address), each at most `MailDiskReader.maxText` characters, as the
    /// reader's search gives them.
    static func fullRows(_ db: OpaquePointer, _ ids: [Int64]) throws -> [Int64: FullRow] {
        guard !ids.isEmpty else { return [:] }
        var out: [Int64: FullRow] = [:]
        let sql = "SELECT m.ROWID, \(MailDiskReader.subjectExpr), a.address, a.comment FROM messages m "
            + "LEFT JOIN subjects s ON s.ROWID = m.subject LEFT JOIN addresses a ON a.ROWID = m.sender "
            + "WHERE m.ROWID IN (" + Array(repeating: "?", count: ids.count).joined(separator: ",") + ")"
        try each(db, sql, ids) { stmt in
            let address = text(stmt, 2) ?? ""
            let comment = text(stmt, 3) ?? ""
            out[sqlite3_column_int64(stmt, 0)] = FullRow(
                title: String((text(stmt, 1) ?? "").prefix(MailDiskReader.maxText)),
                sender: String((comment.isEmpty ? address : "\(comment) <\(address)>").prefix(MailDiskReader.maxText)))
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
