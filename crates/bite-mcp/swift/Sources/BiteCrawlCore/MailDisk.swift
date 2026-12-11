// Mail's own database on disk (dec-wchc5x, dec-bjyev8, dec-7hgssw): where it
// is, whether this process may read it, and whether its layout is one bite
// knows. Nothing here reads a message: the probe sees table names, column
// names and row counts, never a cell value, never a path, account, mailbox
// or subject.
//
// The folder is `<HOME>/Library/Mail/V<n>/MailData/Envelope Index`, the
// highest `V<n>` that holds one (V10 on current releases, V9 and lower
// before). HOME is the one the process has, so a test points it at a
// fixture and the real store is never touched. The database is opened
// read-only through the system libsqlite3, as the Messages reader opens
// chat.db (dec-bmva90): nothing is created, written or checkpointed beside
// it. Only an EPERM or EACCES on the folder or on the database file's own
// stat or open(2) is `no_access` (what macOS answers without Full Disk
// Access); no SQLite error ever is.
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
    /// from community notes on the Envelope Index (never seen on macOS 27).
    public static let known: [MailDiskLayout] = [
        MailDiskLayout(name: "envelope-v1", required: [
            "messages": ["ROWID", "subject", "sender", "date_received", "mailbox", "read"],
            "mailboxes": ["ROWID", "url"],
            "subjects": ["ROWID", "subject"],
            "addresses": ["ROWID", "address"],
        ]),
    ]
}

/// Maps the table and column names of an opened database to a layout.
public enum MailDiskRecognizer {
    /// The name of the first layout whose every required table and column
    /// `schema` holds (table name to column names), or nil: an empty schema,
    /// or one missing a required table or column (a renamed one included),
    /// matches none. Extra tables and extra columns never fail a match.
    public static func recognize(schema: [String: [String]],
                                 layouts: [MailDiskLayout] = MailDiskLayout.known) -> String? {
        guard !schema.isEmpty else { return nil }
        for layout in layouts where !layout.required.isEmpty {
            let matches = layout.required.allSatisfy { table, columns in
                guard let have = schema[table] else { return false }
                let names = Set(have)
                return columns.allSatisfy(names.contains)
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
    /// No `<HOME>/Library/Mail`, or no `V*/MailData/Envelope Index` in it.
    case notFound = "not_found"
    /// The file is there but is not a database SQLite can read, its table
    /// list could not be read, or no known layout matches it.
    case unknownSchema = "unknown_schema"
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
/// for; it then holds every table, sorted by name (empty when none could be
/// read).
public struct MailDiskReport: Equatable {
    public let state: MailDiskState
    public let layout: String?
    public let tables: [MailDiskTable]?
    /// Milliseconds from the start of the probe through locating, opening
    /// and reading the table and column names.
    public let openMs: Int
    /// Milliseconds the row counts took; 0 when none were taken.
    public let countMs: Int

    public init(state: MailDiskState, layout: String?, tables: [MailDiskTable]?, openMs: Int, countMs: Int) {
        self.state = state
        self.layout = layout
        self.tables = tables
        self.openMs = openMs
        self.countMs = countMs
    }

    /// The report as one JSON object with sorted keys: `state`, `layout`
    /// (null when none), `open_ms`, `count_ms`, and `tables` only when the
    /// schema was asked for, each `{name, columns, rows}`.
    public func json() -> String {
        var obj: [String: Any] = [
            "state": state.rawValue,
            "layout": layout ?? NSNull(),
            "open_ms": openMs,
            "count_ms": countMs,
        ]
        if let tables {
            obj["tables"] = tables.map { table -> [String: Any] in
                ["name": table.name, "columns": table.columns, "rows": table.rows ?? NSNull()]
            }
        }
        guard let data = try? JSONSerialization.data(withJSONObject: obj,
                                                     options: [.sortedKeys, .withoutEscapingSlashes]),
              let text = String(data: data, encoding: .utf8) else {
            return "{\"state\":\"\(state.rawValue)\"}"
        }
        return text
    }
}

public enum MailDisk {
    /// The database's file name inside `V<n>/MailData`.
    public static let databaseName = "Envelope Index"
    /// How long a read waits on a lock Mail holds.
    static let busyTimeoutMs: Int32 = 2000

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
    /// holds `MailData/Envelope Index`, and that file's path; or the state
    /// that says why there is none.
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
        for n in versions.sorted(by: >) {
            let folder = root + "/V\(n)"
            let database = folder + "/MailData/" + databaseName
            if stat(database, &info) == 0 {
                if info.st_mode & S_IFMT == S_IFREG { return .success((folder, database)) }
                continue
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

    /// SQLite's primary codes a second try may get past: a lock Mail holds,
    /// an I/O error, a -wal or -shm being swapped.
    private static let retried: Set<Int32> = [SQLITE_BUSY, SQLITE_LOCKED, SQLITE_IOERR, SQLITE_CANTOPEN]

    /// The database opened read-only with its table list readable. A file
    /// that passed the file check and still fails with BUSY, LOCKED, IOERR
    /// or CANTOPEN is tried once more after 200 ms; a CANTOPEN (a WAL
    /// database whose -wal and -shm are gone because Mail is closed, which
    /// a read-only connection may not create) is opened as immutable instead,
    /// but only while Mail is not running, since immutable is safe only with
    /// no writer. Any other failure, or a second one, is `unknown_schema`.
    static func connect(_ path: String, mailRunning: () -> Bool) -> Result<OpaquePointer, MailDiskState> {
        if let state = checkFile(path) { return .failure(state) }
        var attempt = 0
        var triedImmutable = false
        while true {
            attempt += 1
            var db: OpaquePointer?
            var rc = sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil)
            if rc == SQLITE_OK, let handle = db {
                sqlite3_busy_timeout(handle, busyTimeoutMs)
                rc = readable(handle)
                if rc == SQLITE_OK { return .success(handle) }
            }
            sqlite3_close_v2(db)
            let primary = rc & 0xFF
            if primary == SQLITE_CANTOPEN && !triedImmutable && !mailRunning() {
                triedImmutable = true
                if let handle = openImmutable(path) { return .success(handle) }
            }
            if retried.contains(primary) && attempt == 1 {
                usleep(200_000)
                continue
            }
            return .failure(.unknownSchema)
        }
    }

    /// The database through a `file:` URI with `mode=ro&immutable=1`: no
    /// lock, no -wal, no -shm. Nil when that open or its first read fails.
    private static func openImmutable(_ path: String) -> OpaquePointer? {
        let uri = "file:" + uriPath(path) + "?mode=ro&immutable=1"
        var db: OpaquePointer?
        if sqlite3_open_v2(uri, &db, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, nil) == SQLITE_OK, let handle = db {
            sqlite3_busy_timeout(handle, busyTimeoutMs)
            if readable(handle) == SQLITE_OK { return handle }
        }
        sqlite3_close_v2(db)
        return nil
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

    /// The names of the database's tables, SQLite's own (`sqlite_*`) left
    /// out, sorted; nil when the list could not be read.
    static func tableNames(_ db: OpaquePointer) -> [String]? {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let sql = "SELECT name FROM sqlite_master WHERE type = 'table' AND substr(name, 1, 7) <> 'sqlite_' ORDER BY name"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { return nil }
        var names: [String] = []
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { return names }
            guard rc == SQLITE_ROW else { return nil }
            if let name = text(stmt, 0) { names.append(name) }
        }
    }

    /// A table's declared columns in order, through the read-only
    /// `table_info` pragma as a table-valued function with the name bound;
    /// nil when they could not be read (a virtual table whose module this
    /// SQLite lacks, say).
    static func columns(_ db: OpaquePointer, table: String) -> [String]? {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, "SELECT name FROM pragma_table_info(?1) ORDER BY cid", -1, &stmt, nil) == SQLITE_OK
        else { return nil }
        let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
        sqlite3_bind_text(stmt, 1, table, -1, transient)
        var names: [String] = []
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { return names }
            guard rc == SQLITE_ROW else { return nil }
            if let name = text(stmt, 0) { names.append(name) }
        }
    }

    /// A name from `sqlite_master` as a quoted identifier, or nil for one
    /// that is not in `known` (only names the database listed are ever put
    /// into a statement).
    static func quoted(_ name: String, among known: Set<String>) -> String? {
        guard known.contains(name), !name.contains("\u{0}") else { return nil }
        return "\"" + name.replacingOccurrences(of: "\"", with: "\"\"") + "\""
    }

    /// Whether `table` has a rowid a query can name `ROWID`, declared or
    /// not: the statement is only prepared, never stepped.
    private static func hasRowID(_ db: OpaquePointer, table: String, among known: Set<String>) -> Bool {
        guard let name = quoted(table, among: known) else { return false }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        return sqlite3_prepare_v2(db, "SELECT ROWID FROM \(name) LIMIT 0", -1, &stmt, nil) == SQLITE_OK
    }

    /// The table's row count, or nil when it could not be taken.
    private static func rowCount(_ db: OpaquePointer, table: String, among known: Set<String>) -> Int? {
        guard let name = quoted(table, among: known) else { return nil }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, "SELECT COUNT(*) FROM \(name)", -1, &stmt, nil) == SQLITE_OK,
              sqlite3_step(stmt) == SQLITE_ROW else { return nil }
        return Int(sqlite3_column_int64(stmt, 0))
    }

    private static func text(_ stmt: OpaquePointer?, _ column: Int32) -> String? {
        guard sqlite3_column_type(stmt, column) != SQLITE_NULL,
              let ptr = sqlite3_column_text(stmt, column) else { return nil }
        let count = Int(sqlite3_column_bytes(stmt, column))
        return String(decoding: UnsafeBufferPointer(start: ptr, count: count), as: UTF8.self)
    }

    // ── probe ──

    /// Where Mail's database is, whether it can be read and whether a known
    /// layout recognizes it; with `schema`, every table's name, declared
    /// columns and row count too. Never a value, a path, an account or a
    /// mailbox; never a write; never an Apple Event. The recognizer sees a
    /// table's rowid as a `ROWID` column whether or not it is declared;
    /// `tables` lists only the declared ones. Always answers: every failure
    /// is a state.
    public static func probe(home: String? = nil, schema: Bool,
                             layouts: [MailDiskLayout] = MailDiskLayout.known,
                             mailRunning: () -> Bool = { MailDisk.isMailRunning() }) -> MailDiskReport {
        let start = DispatchTime.now().uptimeNanoseconds
        func elapsed(since t: UInt64) -> Int { Int((DispatchTime.now().uptimeNanoseconds - t) / 1_000_000) }
        let noTables: [MailDiskTable]? = schema ? [] : nil
        func stop(_ state: MailDiskState) -> MailDiskReport {
            MailDiskReport(state: state, layout: nil, tables: noTables, openMs: elapsed(since: start), countMs: 0)
        }

        let database: String
        switch locate(home: home ?? MailDisk.home()) {
        case .failure(let state): return stop(state)
        case .success(let found): database = found.database
        }
        let db: OpaquePointer
        switch connect(database, mailRunning: mailRunning) {
        case .failure(let state): return stop(state)
        case .success(let handle): db = handle
        }
        defer { sqlite3_close_v2(db) }

        guard let names = tableNames(db) else { return stop(.unknownSchema) }
        let known = Set(names)
        var declared: [String: [String]] = [:]
        var seen: [String: [String]] = [:]
        for name in names {
            let cols = columns(db, table: name) ?? []
            declared[name] = cols
            seen[name] = !cols.contains("ROWID") && hasRowID(db, table: name, among: known) ? cols + ["ROWID"] : cols
        }
        let layout = MailDiskRecognizer.recognize(schema: seen, layouts: layouts)
        let openMs = elapsed(since: start)

        var tables: [MailDiskTable]?
        var countMs = 0
        if schema {
            let countStart = DispatchTime.now().uptimeNanoseconds
            tables = names.map { MailDiskTable(name: $0, columns: declared[$0] ?? [],
                                               rows: rowCount(db, table: $0, among: known)) }
            countMs = elapsed(since: countStart)
        }
        return MailDiskReport(state: layout == nil ? .unknownSchema : .ready, layout: layout,
                              tables: tables, openMs: openMs, countMs: countMs)
    }
}

/// The `mail_disk` state the crawl pass of this process saw, which every
/// crawl-state.json write carries (`MailCrawler.writeState`). A worker that
/// began no pass (a bulk job, a crawl filtered to one mailbox) has none and
/// copies the file's.
public final class MailDiskLog {
    public static let shared = MailDiskLog()

    private let lock = NSLock()
    private var seen: MailDiskState?

    /// A crawl pass begins: the probe's state becomes the one every write
    /// carries. A probe that throws leaves the state as it was and never
    /// stops the pass.
    public func begin(probe: () throws -> MailDiskReport) {
        do {
            let state = try probe().state
            lock.lock(); defer { lock.unlock() }
            seen = state
        } catch {
            FileHandle.standardError.write(Data("[worker] mail_disk: the probe did not answer\n".utf8))
        }
    }

    /// The state this process's pass saw, nil when none began here.
    public func current() -> MailDiskState? {
        lock.lock(); defer { lock.unlock() }
        return seen
    }

    /// Forget it, as a process that is just starting has none.
    func reset() {
        lock.lock(); defer { lock.unlock() }
        seen = nil
    }
}
