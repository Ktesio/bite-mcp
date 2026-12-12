// Mail's own database on disk (dec-wchc5x, dec-bjyev8, dec-7hgssw): where it
// is, whether this process may read it, and whether its layout is one bite
// knows. Nothing here reads a message: the probe sees table names, column
// names and row counts, never a cell value, never a path, account, mailbox
// or subject.
//
// The folder is `<HOME>/Library/Mail/V<n>/MailData/Envelope Index`, the
// highest `V<n>` that holds one (V10 on current releases, V9 and lower
// before). HOME is the one the process has, so a test points it at a
// fixture and the real store is never touched. The version folder and the
// database are resolved through every symlink, and each must stay inside
// the resolved `<HOME>/Library/Mail`: a link that leads out of it is
// `not_found`, never read. The database is opened read-only through the
// system libsqlite3, as the Messages reader opens chat.db (dec-bmva90):
// with the library this worker links (the tests run against it) nothing is
// created, written or checkpointed beside it; another SQLite may differ.
// Only an EPERM or EACCES on the folder or on the database file's own stat
// or open(2) is `no_access` (what macOS answers without Full Disk Access);
// no SQLite error ever is.
//
// The probe is bounded, since the crawl waits on it before its first write:
// 5 s for all of it (the file checks run on a thread of their own and are
// given up at the deadline; SQLite is interrupted by a progress handler),
// and at most 500 tables examined. Either limit reached is `unknown_schema`
// with `stopped` saying which, and the crawl goes on.
//
// Names are kept as the bytes SQLite holds: two names that differ only by
// Unicode normalization stay two, and a name holding a NUL is never put in
// a statement or printed (`skipped_names` counts it).
//
// The layout is data: `MailDiskLayout.known` lists the tables and columns
// each named layout needs, and the recognizer matches the names read from
// the opened database against it. `envelope-v1` is the community-documented
// shape of the Envelope Index and a guess until a real probe confirms it;
// a layout learned from that output is a change to the list, not the code.

import Foundation
import SQLite3

/// A named layout of Mail's database: the tables it needs and, for each,
/// the columns it needs. Names are case-sensitive.
public struct MailDiskLayout: Equatable {
    public let name: String
    public let required: [String: [String]]

    public init(name: String, required: [String: [String]]) {
        self.name = name
        self.required = required
    }

    /// The layouts bite knows, tried in order. `envelope-v1` is a guess
    /// from community notes on the Envelope Index, and its names were
    /// confirmed by a read-only probe on a macOS 27 Mac (names only). It
    /// requires what `MailDiskReader` reads: the subject and its prefix, message dates, flags and the
    /// deleted mark; a mailbox's url and unread count; a recipient's
    /// message, address and type; an address's display name.
    public static let known: [MailDiskLayout] = [
        MailDiskLayout(name: "envelope-v1", required: [
            "messages": ["ROWID", "subject", "subject_prefix", "sender", "date_sent", "date_received", "mailbox", "read", "flagged", "deleted", "remote_id"],
            "mailboxes": ["ROWID", "url", "unread_count"],
            "subjects": ["ROWID", "subject"],
            "addresses": ["ROWID", "address", "comment"],
            "recipients": ["message", "address", "type"],
        ]),
    ]
}

/// A table or column name as the bytes SQLite holds, never normalized.
public typealias MailDiskName = [UInt8]

/// Maps the table and column names of an opened database to a layout.
public enum MailDiskRecognizer {
    /// `recognize(raw:)` over names given as strings, each taken as its
    /// UTF-8 bytes. (A Swift dictionary already holds two canonically
    /// equivalent keys as one; the probe uses the raw form.)
    public static func recognize(schema: [String: [String]],
                                 layouts: [MailDiskLayout] = MailDiskLayout.known) -> String? {
        var raw: [MailDiskName: [MailDiskName]] = [:]
        for (table, columns) in schema { raw[Array(table.utf8)] = columns.map { Array($0.utf8) } }
        return recognize(raw: raw, layouts: layouts)
    }

    /// The name of the first layout whose every required table and column
    /// `schema` holds (table name to column names, as bytes), or nil: an
    /// empty schema, or one missing a required table or column (a renamed
    /// one included, and one spelled with other bytes for the same text),
    /// matches none. Extra tables and extra columns never fail a match.
    public static func recognize(raw schema: [MailDiskName: [MailDiskName]],
                                 layouts: [MailDiskLayout] = MailDiskLayout.known) -> String? {
        guard !schema.isEmpty else { return nil }
        for layout in layouts where !layout.required.isEmpty {
            let matches = layout.required.allSatisfy { table, columns in
                guard let have = schema[Array(table.utf8)] else { return false }
                let names = Set(have)
                return columns.allSatisfy { names.contains(Array($0.utf8)) }
            }
            if matches { return layout.name }
        }
        return nil
    }
}

/// What the probe found, as the token `bite doctor`, `bite index status` and
/// crawl-state.json's `mail_disk` carry.
public enum MailDiskState: String, Error, CaseIterable {
    /// The database opened read-only and a known layout recognized it.
    case ready
    /// The folder or the database was refused (EPERM or EACCES): no Full
    /// Disk Access.
    case noAccess = "no_access"
    /// No `<HOME>/Library/Mail`, no `V*/MailData/Envelope Index` in it, or
    /// one that resolves to a file outside it.
    case notFound = "not_found"
    /// The file is there but is not a database SQLite can read, its table
    /// list could not be read, no known layout matches it, or the probe
    /// stopped at one of its limits.
    case unknownSchema = "unknown_schema"
}

/// Why a probe stopped short of the whole database (`stopped`).
public enum MailDiskStop: String, CaseIterable {
    /// The probe's deadline passed (`MailDisk.deadlineMs`).
    case deadline
    /// The database has more tables than `MailDisk.tableCap`.
    case tooManyTables = "too_many_tables"
}

/// One table as the probe saw it: its name, its declared columns in order,
/// and its row count (nil when the count could not be taken).
public struct MailDiskTable: Equatable {
    public let name: String
    public let columns: [String]
    public let rows: Int?

    public init(name: String, columns: [String], rows: Int?) {
        self.name = name
        self.columns = columns
        self.rows = rows
    }
}

/// What `MailDisk.probe` found. `tables` is nil unless the schema was asked
/// for; it then holds every table examined, sorted by name (empty when none
/// could be read).
public struct MailDiskReport: Equatable {
    public let state: MailDiskState
    public let layout: String?
    public let tables: [MailDiskTable]?
    /// Milliseconds from the start of the probe through locating, opening
    /// and reading the table and column names.
    public let openMs: Int
    /// Milliseconds the row counts took; 0 when none were taken.
    public let countMs: Int
    /// Which limit stopped the probe, nil when none did.
    public let stopped: MailDiskStop?
    /// Table and column names left out because they hold a NUL.
    public let skippedNames: Int

    public init(state: MailDiskState, layout: String?, tables: [MailDiskTable]?, openMs: Int, countMs: Int,
                stopped: MailDiskStop? = nil, skippedNames: Int = 0) {
        self.state = state
        self.layout = layout
        self.tables = tables
        self.openMs = openMs
        self.countMs = countMs
        self.stopped = stopped
        self.skippedNames = skippedNames
    }

    /// The report as one JSON object with sorted keys: `state`, `layout`
    /// (null when none), `open_ms`, `count_ms`, `stopped` only when a limit
    /// stopped the probe, and `tables` and `skipped_names` only when the
    /// schema was asked for, each table `{name, columns, rows}`.
    public func json() -> String {
        var obj: [String: Any] = [
            "state": state.rawValue,
            "layout": layout ?? NSNull(),
            "open_ms": openMs,
            "count_ms": countMs,
        ]
        if let stopped { obj["stopped"] = stopped.rawValue }
        if let tables {
            obj["tables"] = tables.map { table -> [String: Any] in
                ["name": table.name, "columns": table.columns, "rows": table.rows ?? NSNull()]
            }
            obj["skipped_names"] = skippedNames
        }
        guard let data = try? JSONSerialization.data(withJSONObject: obj,
                                                     options: [.sortedKeys, .withoutEscapingSlashes]),
              let text = String(data: data, encoding: .utf8) else {
            return "{\"state\":\"\(state.rawValue)\"}"
        }
        return text
    }
}

/// The time a probe has left, on a clock a test may replace (nanoseconds,
/// any origin, never going back).
final class MailDiskBudget {
    let clock: () -> UInt64
    let start: UInt64
    let limitNs: UInt64

    init(ms: Int, clock: @escaping () -> UInt64) {
        self.clock = clock
        self.start = clock()
        self.limitNs = UInt64(max(ms, 0)) * 1_000_000
    }

    private var elapsedNs: UInt64 {
        let now = clock()
        return now > start ? now - start : 0
    }

    var expired: Bool { elapsedNs >= limitNs }

    /// Whole milliseconds left, 0 once the deadline has passed.
    var remainingMs: Int {
        let used = elapsedNs
        return used >= limitNs ? 0 : Int((limitNs - used) / 1_000_000)
    }

    /// Milliseconds since `t` on this clock.
    func ms(since t: UInt64) -> Int {
        let now = clock()
        return now > t ? Int((now - t) / 1_000_000) : 0
    }
}

/// A value handed from a worker thread, under a lock.
final class MailDiskBox<T> {
    private let lock = NSLock()
    private var value: T?

    func put(_ v: T) { lock.lock(); value = v; lock.unlock() }
    func take() -> T? { lock.lock(); defer { lock.unlock() }; return value }
}

public enum MailDisk {
    /// The database's file name inside `V<n>/MailData`.
    public static let databaseName = "Envelope Index"
    /// How long a read waits on a lock Mail holds, at most (less when the
    /// probe's deadline is nearer).
    static let busyTimeoutMs: Int32 = 2000
    /// How long the whole probe may take: the file checks, the open, the
    /// table list, the columns and, with the schema, the row counts.
    public static let deadlineMs = 5000
    /// The most tables the probe examines; a database with more is
    /// `unknown_schema`, stopped `too_many_tables`.
    public static let tableCap = 500

    /// HOME as the process has it; the user's home directory only when HOME
    /// is unset or empty.
    public static func home(environment: [String: String] = ProcessInfo.processInfo.environment) -> String {
        environment["HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory()
    }

    /// Whether Mail runs now, seen through the running applications: no
    /// Apple Event, so a closed Mail is never launched.
    public static func isMailRunning() -> Bool {
        MailAE.appRunning(bundleID: MailAE.mailBundleID)
    }

    // ── locate ──

    /// The `V<n>` folder under `<home>/Library/Mail` with the highest n that
    /// holds `MailData/Envelope Index`, and that file's path, both resolved
    /// through every symlink; or the state that says why there is none. A
    /// folder or database that resolves outside the resolved Mail folder is
    /// `not_found`: what a link points at is not Mail's database.
    public static func locate(home: String) -> Result<(folder: String, database: String), MailDiskState> {
        let root = URL(fileURLWithPath: home, isDirectory: true).appendingPathComponent("Library/Mail").path
        var info = stat()
        if stat(root, &info) != 0 { return .failure(fileState(errno)) }
        guard info.st_mode & S_IFMT == S_IFDIR else { return .failure(.notFound) }
        guard let dir = opendir(root) else { return .failure(fileState(errno)) }
        var versions: [Int] = []
        while let entry = readdir(dir) {
            let name = withUnsafeBytes(of: entry.pointee.d_name) { raw -> String in
                let bytes = raw.prefix(Int(entry.pointee.d_namlen))
                return String(decoding: bytes, as: UTF8.self)
            }
            if let n = version(of: name) { versions.append(n) }
        }
        closedir(dir)
        guard let realRoot = resolved(root) else { return .failure(fileState(errno)) }
        for n in versions.sorted(by: >) {
            let folder = root + "/V\(n)"
            let database = folder + "/MailData/" + databaseName
            if stat(database, &info) == 0 {
                guard info.st_mode & S_IFMT == S_IFREG else { continue }
                guard let realFolder = resolved(folder), let realDatabase = resolved(database) else {
                    return .failure(fileState(errno))
                }
                // the newest store found leads elsewhere: not passed over
                // for an older one, and not read
                guard isInside(realFolder, realRoot), isInside(realDatabase, realFolder) else {
                    return .failure(.notFound)
                }
                return .success((realFolder, realDatabase))
            }
            // the newest folder closed to this process is not passed over
            // for an older one: that would read a stale store
            if refused(errno) { return .failure(.noAccess) }
        }
        return .failure(.notFound)
    }

    /// n for a folder named `V<n>`, else nil.
    static func version(of name: String) -> Int? {
        guard name.hasPrefix("V"), name.count >= 2, name.count <= 7 else { return nil }
        let digits = name.dropFirst()
        guard digits.allSatisfy({ $0.isASCII && $0.isNumber }) else { return nil }
        return Int(digits)
    }

    /// `path` with every symlink resolved, nil (errno set) when it cannot be.
    static func resolved(_ path: String) -> String? {
        guard let real = realpath(path, nil) else { return nil }
        defer { free(real) }
        return String(cString: real)
    }

    /// Whether `path` lies under `dir`, compared byte for byte (never by
    /// Unicode equivalence) and only at a `/`.
    static func isInside(_ path: String, _ dir: String) -> Bool {
        var prefix = Array(dir.utf8)
        if prefix.last != UInt8(ascii: "/") { prefix.append(UInt8(ascii: "/")) }
        let bytes = Array(path.utf8)
        return bytes.count > prefix.count && bytes.starts(with: prefix)
    }

    private static func refused(_ err: Int32) -> Bool { err == EPERM || err == EACCES }

    /// A file-level error as a state: a refusal is `no_access`, anything
    /// else (ENOENT, ENOTDIR and the rest) `not_found`.
    private static func fileState(_ err: Int32) -> MailDiskState {
        refused(err) ? .noAccess : .notFound
    }

    // ── open, read-only ──

    /// The file-level check before SQLite sees the path, the only place a
    /// refusal is read: the database's own stat and read-only open(2).
    private static func checkFile(_ path: String) -> MailDiskState? {
        var info = stat()
        if stat(path, &info) != 0 { return fileState(errno) }
        let fd = Darwin.open(path, O_RDONLY | O_CLOEXEC)
        if fd < 0 {
            let err = errno
            return refused(err) ? .noAccess : (err == ENOENT || err == ENOTDIR ? .notFound : .unknownSchema)
        }
        Darwin.close(fd)
        return nil
    }

    /// Every file-level step: locate the database (resolved, inside Mail's
    /// folder) and check it can be opened. The resolved path, or the state.
    static func findDatabase(home: String) -> Result<String, MailDiskState> {
        switch locate(home: home) {
        case .failure(let state): return .failure(state)
        case .success(let found):
            if let state = checkFile(found.database) { return .failure(state) }
            return .success(found.database)
        }
    }

    /// `work` run on a thread of its own, its answer when it gives one
    /// within `ms`, nil otherwise. A file system that stalls keeps that
    /// thread, never the caller.
    static func within<T>(ms: Int, _ work: @escaping () -> T) -> T? {
        guard ms > 0 else { return nil }
        let box = MailDiskBox<T>()
        let done = DispatchSemaphore(value: 0)
        let thread = Thread {
            box.put(work())
            done.signal()
        }
        thread.start()
        guard done.wait(timeout: .now() + .milliseconds(ms)) == .success else { return nil }
        return box.take()
    }

    /// SQLite's primary codes a second try may get past: a lock Mail holds,
    /// an I/O error, a -wal or -shm being swapped.
    private static let retried: Set<Int32> = [SQLITE_BUSY, SQLITE_LOCKED, SQLITE_IOERR, SQLITE_CANTOPEN]

    /// The database opened read-only with its table list readable, and
    /// whether it was opened immutable. A file that passed the file check
    /// and still fails with BUSY, LOCKED, IOERR or CANTOPEN is tried once
    /// more after 200 ms (when the deadline leaves time for it); a CANTOPEN
    /// (a WAL database whose -wal and -shm are gone because Mail is closed,
    /// which a read-only connection may not create) is opened as immutable
    /// instead, but only when `immutableAllowed` and while Mail is not
    /// running, since immutable is safe only with no writer. Any other
    /// failure, or a second one, is `unknown_schema`.
    static func connect(_ path: String, mailRunning: () -> Bool, budget: MailDiskBudget,
                        immutableAllowed: Bool = true) -> Result<(db: OpaquePointer, immutable: Bool), MailDiskState> {
        var attempt = 0
        var triedImmutable = !immutableAllowed
        while true {
            attempt += 1
            if budget.expired { return .failure(.unknownSchema) }
            var db: OpaquePointer?
            var rc = sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil)
            if rc == SQLITE_OK, let handle = db {
                bound(handle, by: budget)
                rc = readable(handle)
                if rc == SQLITE_OK { return .success((handle, false)) }
            }
            sqlite3_close_v2(db)
            let primary = rc & 0xFF
            if primary == SQLITE_CANTOPEN && !triedImmutable && !mailRunning() {
                triedImmutable = true
                if let handle = openImmutable(path, budget: budget) { return .success((handle, true)) }
            }
            if retried.contains(primary) && attempt == 1 && budget.remainingMs > 200 {
                usleep(200_000)
                continue
            }
            return .failure(.unknownSchema)
        }
    }

    /// The database through a `file:` URI with `mode=ro&immutable=1`: no
    /// lock, no -wal, no -shm. Nil when that open or its first read fails.
    private static func openImmutable(_ path: String, budget: MailDiskBudget) -> OpaquePointer? {
        let uri = "file:" + uriPath(path) + "?mode=ro&immutable=1"
        var db: OpaquePointer?
        if sqlite3_open_v2(uri, &db, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, nil) == SQLITE_OK, let handle = db {
            bound(handle, by: budget)
            if readable(handle) == SQLITE_OK { return handle }
        }
        sqlite3_close_v2(db)
        return nil
    }

    /// The deadline on a connection: a busy wait no longer than what is
    /// left, and a progress handler that interrupts any statement once the
    /// deadline has passed. `budget` outlives every handle it bounds.
    private static func bound(_ db: OpaquePointer, by budget: MailDiskBudget) {
        sqlite3_busy_timeout(db, Int32(min(Int(busyTimeoutMs), max(budget.remainingMs, 1))))
        sqlite3_progress_handler(db, 100, { context in
            guard let context else { return 0 }
            return Unmanaged<MailDiskBudget>.fromOpaque(context).takeUnretainedValue().expired ? 1 : 0
        }, Unmanaged.passUnretained(budget).toOpaque())
    }

    /// A path for a `file:` URI: every byte but the unreserved ones and `/`
    /// percent-encoded (the space in `Envelope Index`, and any `?`, `#` or
    /// `%` a HOME may hold).
    static func uriPath(_ path: String) -> String {
        var out = ""
        for byte in path.utf8 {
            let c = Character(Unicode.Scalar(byte))
            if byte < 0x80 && (c.isLetter || c.isNumber || "/-._~".contains(c)) {
                out.append(c)
            } else {
                out += String(format: "%%%02X", byte)
            }
        }
        return out
    }

    /// Whether the table list can be read: SQLITE_OK, or the code the read
    /// stopped with (where a database that is not one says NOTADB, and a
    /// WAL database with no -shm says CANTOPEN).
    private static func readable(_ db: OpaquePointer) -> Int32 {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let prepared = sqlite3_prepare_v2(db, "SELECT count(*) FROM sqlite_master", -1, &stmt, nil)
        guard prepared == SQLITE_OK else { return prepared }
        let rc = sqlite3_step(stmt)
        return rc == SQLITE_ROW ? SQLITE_OK : rc
    }

    // ── read names and counts ──

    /// A statement prepared from bytes, so a name in it is exactly the bytes
    /// the database listed.
    private static func prepare(_ db: OpaquePointer, _ sql: [UInt8], _ stmt: inout OpaquePointer?) -> Int32 {
        sql.withUnsafeBufferPointer { buf in
            buf.withMemoryRebound(to: CChar.self) { sqlite3_prepare_v2(db, $0.baseAddress, Int32($0.count), &stmt, nil) }
        }
    }

    /// The first column of every row, as bytes; a name holding a NUL is
    /// left out and counted. Nil when a step fails.
    static func names(_ stmt: OpaquePointer?) -> (names: [MailDiskName], skipped: Int)? {
        var names: [MailDiskName] = []
        var skipped = 0
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { return (names, skipped) }
            guard rc == SQLITE_ROW else { return nil }
            guard let name = bytes(stmt, 0) else { continue }
            if name.contains(0) { skipped += 1 } else { names.append(name) }
        }
    }

    /// The names of the database's tables, SQLite's own (`sqlite_*`) left
    /// out, sorted by their bytes, at most `limit` of them; nil when the
    /// list could not be read.
    static func tableNames(_ db: OpaquePointer, limit: Int = tableCap + 1) -> (names: [MailDiskName], skipped: Int)? {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let sql = "SELECT name FROM sqlite_master WHERE type = 'table' AND substr(name, 1, 7) <> 'sqlite_' "
            + "ORDER BY name LIMIT \(max(limit, 0))"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { return nil }
        return names(stmt)
    }

    /// A table's declared columns in order, through the read-only
    /// `table_info` pragma as a table-valued function with the name bound
    /// as its bytes; nil when they could not be read (a virtual table whose
    /// module this SQLite lacks, say).
    static func columns(_ db: OpaquePointer, table: MailDiskName) -> (names: [MailDiskName], skipped: Int)? {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, "SELECT name FROM pragma_table_info(?1) ORDER BY cid", -1, &stmt, nil) == SQLITE_OK
        else { return nil }
        let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
        let bound = table.withUnsafeBufferPointer { buf in
            buf.withMemoryRebound(to: CChar.self) {
                sqlite3_bind_text(stmt, 1, $0.baseAddress, Int32($0.count), transient)
            }
        }
        guard bound == SQLITE_OK else { return nil }
        return names(stmt)
    }

    /// A name from `sqlite_master` as a quoted identifier, or nil for one
    /// that is not in `known` or holds a NUL (only names the database listed
    /// are ever put into a statement).
    static func quoted(_ name: MailDiskName, among known: Set<MailDiskName>) -> [UInt8]? {
        guard known.contains(name), !name.contains(0) else { return nil }
        var out: [UInt8] = [UInt8(ascii: "\"")]
        for byte in name {
            out.append(byte)
            if byte == UInt8(ascii: "\"") { out.append(byte) }
        }
        out.append(UInt8(ascii: "\""))
        return out
    }

    /// Whether `table` has a rowid a query can name `ROWID`, declared or
    /// not: the statement is only prepared, never stepped.
    private static func hasRowID(_ db: OpaquePointer, table: MailDiskName, among known: Set<MailDiskName>) -> Bool {
        guard let name = quoted(table, among: known) else { return false }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        return prepare(db, Array("SELECT ROWID FROM ".utf8) + name + Array(" LIMIT 0".utf8), &stmt) == SQLITE_OK
    }

    /// The table's row count, or nil when it could not be taken.
    private static func rowCount(_ db: OpaquePointer, table: MailDiskName, among known: Set<MailDiskName>) -> Int? {
        guard let name = quoted(table, among: known) else { return nil }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard prepare(db, Array("SELECT COUNT(*) FROM ".utf8) + name, &stmt) == SQLITE_OK,
              sqlite3_step(stmt) == SQLITE_ROW else { return nil }
        return Int(sqlite3_column_int64(stmt, 0))
    }

    private static func bytes(_ stmt: OpaquePointer?, _ column: Int32) -> MailDiskName? {
        guard sqlite3_column_type(stmt, column) != SQLITE_NULL,
              let ptr = sqlite3_column_text(stmt, column) else { return nil }
        let count = Int(sqlite3_column_bytes(stmt, column))
        return Array(UnsafeBufferPointer(start: ptr, count: count))
    }

    // ── probe ──

    /// What one read of an opened database found.
    struct Examined {
        var layout: String?
        var tables: [MailDiskTable]?
        /// The table list could not be read.
        var failed = false
        var stopped: MailDiskStop?
        var skipped = 0
        var openMs = 0
        var countMs = 0

        var state: MailDiskState {
            failed || stopped != nil || layout == nil ? .unknownSchema : .ready
        }

        func report() -> MailDiskReport {
            MailDiskReport(state: state, layout: state == .ready ? layout : nil, tables: tables,
                           openMs: openMs, countMs: countMs, stopped: stopped, skippedNames: skipped)
        }
    }

    /// Read the names (and with `schema` the counts) of an opened database,
    /// within the budget, at most `tableCap` tables.
    static func examine(_ db: OpaquePointer, schema: Bool, layouts: [MailDiskLayout],
                        budget: MailDiskBudget) -> Examined {
        var out = Examined()
        out.tables = schema ? [] : nil
        func finish() -> Examined {
            out.openMs = budget.ms(since: budget.start)
            return out
        }
        guard let listed = tableNames(db) else {
            if budget.expired { out.stopped = .deadline } else { out.failed = true }
            return finish()
        }
        out.skipped = listed.skipped
        var names = listed.names
        if names.count > tableCap {
            out.stopped = .tooManyTables
            names = Array(names.prefix(tableCap))
            if !schema { return finish() }
        }
        let known = Set(names)
        let rowid = Array("ROWID".utf8)
        var declared: [MailDiskName: [MailDiskName]] = [:]
        var seen: [MailDiskName: [MailDiskName]] = [:]
        var examined: [MailDiskName] = []
        for name in names {
            if budget.expired { out.stopped = .deadline; break }
            let cols = columns(db, table: name)
            if cols == nil && budget.expired { out.stopped = .deadline; break }
            out.skipped += cols?.skipped ?? 0
            let have = cols?.names ?? []
            declared[name] = have
            seen[name] = !have.contains(rowid) && hasRowID(db, table: name, among: known) ? have + [rowid] : have
            examined.append(name)
        }
        if out.stopped == nil { out.layout = MailDiskRecognizer.recognize(raw: seen, layouts: layouts) }
        out.openMs = budget.ms(since: budget.start)

        if schema {
            let countStart = budget.clock()
            out.tables = examined.map { name in
                var rows: Int?
                if out.stopped != .deadline {
                    rows = rowCount(db, table: name, among: known)
                    if budget.expired { out.stopped = .deadline; rows = nil }
                }
                let columns = (declared[name] ?? []).map { String(decoding: $0, as: UTF8.self) }
                return MailDiskTable(name: String(decoding: name, as: UTF8.self), columns: columns, rows: rows)
            }
            out.countMs = budget.ms(since: countStart)
        }
        return out
    }

    /// Where Mail's database is, whether it can be read and whether a known
    /// layout recognizes it; with `schema`, every table's name, declared
    /// columns and row count too. Never a value, a path, an account or a
    /// mailbox; never a write; never an Apple Event. The recognizer sees a
    /// table's rowid as a `ROWID` column whether or not it is declared;
    /// `tables` lists only the declared ones. Always answers within about
    /// `deadlineMs` (on `clock`): every failure is a state, and a limit
    /// reached is `unknown_schema` with `stopped`.
    ///
    /// A read through the immutable open (Mail was closed when it began) is
    /// trusted only when Mail is still closed after it: if Mail started, or
    /// the read failed or found no layout, the probe reads once more through
    /// the plain read-only open. When Mail started, only that second read
    /// counts; when it is still closed and the plain open cannot read the
    /// file, the immutable read stands.
    public static func probe(home: String? = nil, schema: Bool,
                             layouts: [MailDiskLayout] = MailDiskLayout.known,
                             mailRunning: () -> Bool = { MailDisk.isMailRunning() },
                             deadlineMs: Int = MailDisk.deadlineMs,
                             clock: @escaping () -> UInt64 = { DispatchTime.now().uptimeNanoseconds },
                             find: ((String) -> Result<String, MailDiskState>)? = nil) -> MailDiskReport {
        let budget = MailDiskBudget(ms: deadlineMs, clock: clock)
        func stop(_ state: MailDiskState, _ why: MailDiskStop? = nil) -> MailDiskReport {
            MailDiskReport(state: state, layout: nil, tables: schema ? [] : nil,
                           openMs: budget.ms(since: budget.start), countMs: 0, stopped: why)
        }
        func refused(_ state: MailDiskState) -> MailDiskReport {
            budget.expired ? stop(.unknownSchema, .deadline) : stop(state)
        }

        let homePath = home ?? MailDisk.home()
        let finder = find ?? { findDatabase(home: $0) }
        guard let found = within(ms: budget.remainingMs, { finder(homePath) }) else {
            return stop(.unknownSchema, .deadline)
        }
        let database: String
        switch found {
        case .failure(let state): return stop(state)
        case .success(let path): database = path
        }

        let first: Examined
        let immutable: Bool
        switch connect(database, mailRunning: mailRunning, budget: budget) {
        case .failure(let state): return refused(state)
        case .success(let opened):
            first = examine(opened.db, schema: schema, layouts: layouts, budget: budget)
            sqlite3_close_v2(opened.db)
            immutable = opened.immutable
        }
        guard immutable, first.stopped != .deadline else { return first.report() }

        let started = mailRunning()
        guard started || first.failed || first.layout == nil else { return first.report() }
        switch connect(database, mailRunning: mailRunning, budget: budget, immutableAllowed: false) {
        case .success(let opened):
            let second = examine(opened.db, schema: schema, layouts: layouts, budget: budget)
            sqlite3_close_v2(opened.db)
            return second.report()
        case .failure(let state):
            return started ? refused(state) : first.report()
        }
    }
}

/// The `mail_disk` state the crawl pass of this process saw and when it was
/// seen (epoch ms), which every crawl-state.json write carries
/// (`MailCrawler.writeState`) as `mail_disk` and `mail_disk_at_ms`. A worker
/// that began no pass (a bulk job, a crawl filtered to one mailbox) has none
/// and copies the file's.
public final class MailDiskLog {
    public static let shared = MailDiskLog()

    private let lock = NSLock()
    private var seen: (state: MailDiskState, atMs: Int64)?

    /// A crawl pass begins: the probe's state, stamped with `nowMs` once it
    /// answered, becomes the one every write carries. A probe that throws
    /// leaves the state as it was and never stops the pass.
    public func begin(probe: () throws -> MailDiskReport,
                      nowMs: () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) }) {
        do {
            let state = try probe().state
            let at = nowMs()
            lock.lock(); defer { lock.unlock() }
            seen = (state, at)
        } catch {
            FileHandle.standardError.write(Data("[worker] mail_disk: the probe did not answer\n".utf8))
        }
    }

    /// The state this process's pass saw, nil when none began here.
    public func current() -> MailDiskState? {
        lock.lock(); defer { lock.unlock() }
        return seen?.state
    }

    /// The state and its stamp, nil when no pass began here.
    public func stamped() -> (state: MailDiskState, atMs: Int64?)? {
        lock.lock(); defer { lock.unlock() }
        return seen.map { ($0.state, $0.atMs) }
    }

    /// Forget it, as a process that is just starting has none.
    func reset() {
        lock.lock(); defer { lock.unlock() }
        seen = nil
    }
}
