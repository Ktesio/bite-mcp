// Metadata reads from Mail's own database (int-gjwx9v): accounts, mailboxes
// and message search, answered from the Envelope Index that `MailDisk`
// locates, recognizes and opens read-only (the same bounds: 5 s for the
// whole call, immutable only while Mail is not running, the database
// resolved inside Mail's folder). Nothing is written, no Apple Event is sent
// and Mail is never launched.
//
// Every value reaches SQL as a bound parameter; text filters go through LIKE
// with `%`, `_` and the escape character escaped. A failure is a typed
// `MailDiskReadError`, never a message holding a path, an account name or an
// address.
//
// Accounts are not in the Envelope Index: a mailbox's url is
// `<scheme>://<ACCOUNT-UUID>/<path>`, and the names and addresses come from
// the Accounts database (`<home>/Library/Accounts/Accounts4.sqlite`, table
// ZACCOUNT, ZIDENTIFIER = that UUID), opened the same read-only way. When it
// cannot be read, or holds no row for a UUID that is needed, the reader
// fails with `accountNamesUnavailable` and invents nothing.
import Foundation
import SQLite3

/// Why a disk read gave no answer. `token` is what a caller reports as the
/// reason it fell back to Apple Events.
public enum MailDiskReadError: String, Error, CaseIterable {
    case noAccess = "no_access"
    case notFound = "not_found"
    case unknownSchema = "unknown_schema"
    case openFailed = "open_failed"
    case queryError = "query_error"
    case accountNamesUnavailable = "account_names_unavailable"

    public var token: String { rawValue }
}

/// What a reader did, counted (int-x6p2nj#ac4): the statements it ran on the
/// Mail and Accounts connections it opened, the rows the engine examined
/// (`sqlite3_stmt_status` VM steps and full-scan steps, summed) and the
/// message files it read. A counter only: it changes no query and no result.
/// Set through `MailDiskReadSource.stats`; nil (the default) counts nothing.
public final class MailDiskStats {
    private let lock = NSLock()
    private var counts = (statements: 0, vmSteps: 0, fullScanSteps: 0, files: 0)

    public init() {}

    public struct Snapshot: Equatable {
        public let statements: Int
        /// Sum of SQLITE_STMTSTATUS_VM_STEP over the statements: virtual machine
        /// operations (about six per row of an index range), not rows.
        public let vmSteps: Int
        /// Sum of SQLITE_STMTSTATUS_FULLSCAN_STEP over the statements.
        public let fullScanSteps: Int
        public let filesRead: Int
    }

    public var snapshot: Snapshot {
        lock.lock(); defer { lock.unlock() }
        return Snapshot(statements: counts.statements, vmSteps: counts.vmSteps,
                        fullScanSteps: counts.fullScanSteps, filesRead: counts.files)
    }

    public func reset() { lock.lock(); counts = (0, 0, 0, 0); lock.unlock() }

    func noteFileRead() { lock.lock(); counts.files += 1; lock.unlock() }

    func record(_ stmt: OpaquePointer?) {
        guard let stmt else { return }
        // the transaction brackets are not queries
        if let sql = sqlite3_sql(stmt) {
            let head = String(cString: sql).prefix(8).uppercased()
            if head.hasPrefix("BEGIN") || head.hasPrefix("COMMIT") || head.hasPrefix("ROLLBACK") { return }
        }
        lock.lock()
        counts.statements += 1
        counts.vmSteps += Int(sqlite3_stmt_status(stmt, SQLITE_STMTSTATUS_VM_STEP, 0))
        counts.fullScanSteps += Int(sqlite3_stmt_status(stmt, SQLITE_STMTSTATUS_FULLSCAN_STEP, 0))
        lock.unlock()
    }

    /// Counts every statement of `db` as it completes. The counter must
    /// outlive the connection (the source holds it).
    func attach(_ db: OpaquePointer) {
        sqlite3_trace_v2(db, UInt32(SQLITE_TRACE_PROFILE), { _, ctx, p, _ in
            if let ctx { Unmanaged<MailDiskStats>.fromOpaque(ctx).takeUnretainedValue().record(OpaquePointer(p)) }
            return 0
        }, Unmanaged.passUnretained(self).toOpaque())
    }
}

/// Where the reader looks and how it is bounded; a test points `home` at a
/// fixture folder so the real `~/Library/Mail` is never touched.
public struct MailDiskReadSource {
    public var home: String
    /// The Accounts database; nil is `<home>/Library/Accounts/Accounts4.sqlite`.
    public var accountsDatabase: String?
    public var mailRunning: () -> Bool
    public var deadlineMs: Int
    public var clock: () -> UInt64
    /// Counts what the reader runs; nil counts nothing.
    public var stats: MailDiskStats?

    public init(home: String = MailDisk.home(), accountsDatabase: String? = nil,
                mailRunning: @escaping () -> Bool = { MailDisk.isMailRunning() },
                deadlineMs: Int = MailDisk.deadlineMs,
                clock: @escaping () -> UInt64 = { DispatchTime.now().uptimeNanoseconds },
                stats: MailDiskStats? = nil) {
        self.stats = stats
        self.home = home
        self.accountsDatabase = accountsDatabase
        self.mailRunning = mailRunning
        self.deadlineMs = deadlineMs
        self.clock = clock
    }

    var accountsPath: String {
        accountsDatabase ?? URL(fileURLWithPath: home, isDirectory: true)
            .appendingPathComponent("Library/Accounts/Accounts4.sqlite").path
    }
}

public struct MailDiskAccount: Equatable {
    public let name: String
    public let email: String
}

public struct MailDiskMailbox: Equatable {
    /// The last decoded path component of the mailbox url (what Mail calls its name).
    public let name: String
    /// The account's name.
    public let account: String
    public let unread: Int
}

public struct MailDiskMessage: Equatable {
    /// messages.ROWID.
    public let id: String
    public let mailbox: String
    /// The prefix and the subject together ("Re: Invoice"), at most
    /// `MailDiskReader.maxText` characters.
    public let subject: String
    /// "Name <address>" when a display name exists, else the address; at
    /// most `MailDiskReader.maxText` characters.
    public let from: String
    /// messages.date_sent, read as unix seconds; nil when it is NULL or 0.
    public let date: Date?
    public let read: Bool
    public let flagged: Bool
    /// To-recipient addresses; empty when none.
    public let to: [String]
}

public struct MailDiskSearchQuery {
    public var mailbox: String?
    public var account: String?
    public var from: String?
    public var to: String?
    public var subject: String?
    public var unread: Bool?
    public var flagged: Bool?
    public var since: Date?
    public var until: Date?
    public var limit: Int
    /// Rows to pass over before the first one returned.
    public var skip: Int
    /// Leave the total out (`count` nil): the cheap path for a paged read.
    public var skipCount: Bool

    public init(mailbox: String? = nil, account: String? = nil, from: String? = nil, to: String? = nil,
                subject: String? = nil, unread: Bool? = nil, flagged: Bool? = nil,
                since: Date? = nil, until: Date? = nil, limit: Int = 20, skip: Int = 0, skipCount: Bool = false) {
        self.mailbox = mailbox
        self.account = account
        self.from = from
        self.to = to
        self.subject = subject
        self.unread = unread
        self.flagged = flagged
        self.since = since
        self.until = until
        self.limit = limit
        self.skip = skip
        self.skipCount = skipCount
    }
}

public struct MailDiskSearchResult: Equatable {
    /// Newest first.
    public let messages: [MailDiskMessage]
    /// Every message that matches (not just the page); nil when `skipCount`.
    public let count: Int?
}

public struct MailDiskReader {
    public let source: MailDiskReadSource

    public init(source: MailDiskReadSource = MailDiskReadSource()) {
        self.source = source
    }

    /// The most messages one search returns.
    public static let maxLimit = 1000
    /// The most characters of a returned subject or sender.
    public static let maxText = 2000

    // ── public API ──

    /// The accounts whose names the Accounts database holds; a mailbox of an
    /// account it does not know (an orphan, a `local://` store) is skipped.
    public func accounts() throws -> [MailDiskAccount] {
        try withEnvelope { db, budget in
            let boxes = try mailboxRows(db)
            let names = try accountNames(Set(boxes.map { $0.account }), budget: budget)
            return names.values.map { MailDiskAccount(name: $0.name, email: $0.email) }
                .sorted { ($0.name.lowercased(), $0.email) < ($1.name.lowercased(), $1.email) }
        }
    }

    /// Mailboxes of the accounts that resolve. With `account`, only that
    /// account's; if none matches while some mailbox belongs to an account
    /// that does not resolve, the answer is `accountNamesUnavailable` (the
    /// account asked for may be that one), never an empty list.
    public func mailboxes(account: String? = nil) throws -> [MailDiskMailbox] {
        try withEnvelope { db, budget in
            let boxes = try mailboxRows(db)
            let names = try accountNames(Set(boxes.map { $0.account }), budget: budget)
            var out: [MailDiskMailbox] = []
            var unresolved = false
            for box in boxes {
                guard let acct = names[box.account]?.name else { unresolved = true; continue }
                if let account, acct.caseInsensitiveCompare(account) != .orderedSame { continue }
                out.append(MailDiskMailbox(name: box.name, account: acct, unread: box.unread))
            }
            if account != nil, out.isEmpty, unresolved { throw MailDiskReadError.accountNamesUnavailable }
            return out
        }
    }

    /// The name of the account with this id (as a mailbox url holds it), or
    /// nil when the Accounts database has no row for it. Throws
    /// `accountNamesUnavailable` when that database cannot be read.
    public func accountName(id: String) throws -> String? {
        try withEnvelope { _, budget in try accountNames([id], budget: budget)[id]?.name }
    }

    public func search(_ query: MailDiskSearchQuery) throws -> MailDiskSearchResult {
        try withEnvelope { db, budget in
            try runSearch(db, budget, query)
        }
    }

    // ── opening ──

    /// `body` over the Envelope Index, opened and recognized within one
    /// budget. A read through the immutable open is trusted only while Mail
    /// is still closed after it, else it is done again through the plain open.
    func withEnvelope<T>(_ body: (OpaquePointer, MailDiskBudget) throws -> T) throws -> T {
        let budget = MailDiskBudget(ms: source.deadlineMs, clock: source.clock)
        let home = source.home
        guard let found = MailDisk.within(ms: budget.remainingMs, { MailDisk.findDatabase(home: home) }) else {
            throw MailDiskReadError.openFailed
        }
        let path: String
        switch found {
        case .failure(let state): throw Self.map(state)
        case .success(let p): path = p
        }
        var immutableAllowed = true
        while true {
            let opened: (db: OpaquePointer, immutable: Bool)
            switch MailDisk.connect(path, mailRunning: source.mailRunning, budget: budget,
                                    immutableAllowed: immutableAllowed) {
            case .failure: throw MailDiskReadError.openFailed
            case .success(let o): opened = o
            }
            defer { sqlite3_close_v2(opened.db) }
            source.stats?.attach(opened.db)
            let examined = MailDisk.examine(opened.db, schema: false, layouts: MailDiskLayout.known, budget: budget)
            guard examined.state == .ready else {
                if opened.immutable { immutableAllowed = false; continue }
                throw MailDiskReadError.unknownSchema
            }
            Self.registerFold(opened.db)
            // one read transaction: the lookups, the page, the recipients
            // and the count of a call see one snapshot while Mail writes
            // (BEGIN only reads; the immutable open has no writer to race)
            let snapshot = !opened.immutable
            if snapshot { sqlite3_exec(opened.db, "BEGIN", nil, nil, nil) }
            let result: T
            do { result = try body(opened.db, budget) } catch {
                if snapshot { sqlite3_exec(opened.db, "ROLLBACK", nil, nil, nil) }
                throw error
            }
            if snapshot { sqlite3_exec(opened.db, "COMMIT", nil, nil, nil) }
            if opened.immutable && source.mailRunning() { immutableAllowed = false; continue }
            return result
        }
    }

    private static func map(_ state: MailDiskState) -> MailDiskReadError {
        switch state {
        case .noAccess: return .noAccess
        case .notFound: return .notFound
        case .unknownSchema: return .openFailed
        case .ready: return .openFailed
        }
    }

    // ── accounts database ──

    struct AccountRow {
        let name: String
        let email: String
    }

    /// The name and address of each UUID the Accounts database has a row
    /// for (the UUIDs are bound, uppercased, in the WHERE); a UUID with no
    /// row is left out. Throws `accountNamesUnavailable` when the database
    /// cannot be read: a symlink or a path leaving `Library/Accounts` is
    /// refused, and it is never opened immutable (accountsd writes it in
    /// WAL), so a WAL database with no -wal or -shm is unavailable.
    func accountNames(_ uuids: Set<String>, budget: MailDiskBudget) throws -> [String: AccountRow] {
        guard !uuids.isEmpty else { return [:] }
        let path = source.accountsPath
        var info = stat()
        guard lstat(path, &info) == 0, info.st_mode & S_IFMT == S_IFREG else { throw MailDiskReadError.accountNamesUnavailable }
        let folder = (path as NSString).deletingLastPathComponent
        guard let real = MailDisk.resolved(path), let realFolder = MailDisk.resolved(folder),
              MailDisk.isInside(real, realFolder),
              case .success(let opened) = MailDisk.connect(real, mailRunning: source.mailRunning, budget: budget,
                                                           immutableAllowed: false)
        else { throw MailDiskReadError.accountNamesUnavailable }
        defer { sqlite3_close_v2(opened.db) }
        source.stats?.attach(opened.db)
        var out: [String: AccountRow] = [:]
        let byUpper = Dictionary(uuids.map { ($0.uppercased(), $0) }, uniquingKeysWith: { a, _ in a })
        let wanted = Array(byUpper.keys)
        for start in stride(from: 0, to: wanted.count, by: 400) {
            let chunk = Array(wanted[start..<min(start + 400, wanted.count)])
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            let sql = "SELECT ZIDENTIFIER, ZACCOUNTDESCRIPTION, ZUSERNAME FROM ZACCOUNT WHERE UPPER(ZIDENTIFIER) IN ("
                + Array(repeating: "?", count: chunk.count).joined(separator: ",") + ")"
            guard sqlite3_prepare_v2(opened.db, sql, -1, &stmt, nil) == SQLITE_OK else {
                throw MailDiskReadError.accountNamesUnavailable
            }
            try bind(stmt, chunk.map { .text($0) }, as: .accountNamesUnavailable)
            while true {
                let rc = sqlite3_step(stmt)
                if rc == SQLITE_DONE { break }
                guard rc == SQLITE_ROW else { throw MailDiskReadError.accountNamesUnavailable }
                guard let id = text(stmt, 0), let name = text(stmt, 1), !name.isEmpty,
                      let original = byUpper[id.uppercased()] else { continue }
                out[original] = AccountRow(name: name, email: text(stmt, 2) ?? "")
            }
        }
        return out
    }

    // ── mailboxes ──

    struct MailboxRow {
        let rowid: Int64
        let account: String
        let name: String
        let unread: Int
        /// Path components in the url: 1 for a top-level mailbox.
        let depth: Int
    }

    /// Every mailbox, with its url split into account id and decoded name.
    func mailboxRows(_ db: OpaquePointer) throws -> [MailboxRow] {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, "SELECT ROWID, url, unread_count FROM mailboxes ORDER BY ROWID", -1, &stmt, nil)
                == SQLITE_OK else { throw MailDiskReadError.queryError }
        var out: [MailboxRow] = []
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { break }
            guard rc == SQLITE_ROW else { throw MailDiskReadError.queryError }
            guard let url = text(stmt, 1), let parts = Self.split(url: url) else { continue }
            out.append(MailboxRow(rowid: sqlite3_column_int64(stmt, 0), account: parts.account,
                                  name: parts.name, unread: Int(sqlite3_column_int64(stmt, 2)), depth: parts.depth))
        }
        return out
    }

    /// `<scheme>://<account>/<path>` as the account id and the last decoded
    /// path component; nil for a url with no account or no path.
    static func split(url: String) -> (account: String, name: String, depth: Int)? {
        guard let schemeEnd = url.range(of: "://") else { return nil }
        let rest = url[schemeEnd.upperBound...]
        guard let slash = rest.firstIndex(of: "/") else { return nil }
        let account = String(rest[..<slash])
        let components = rest[rest.index(after: slash)...].split(separator: "/", omittingEmptySubsequences: true)
        guard !account.isEmpty, let last = components.last else { return nil }
        return (account, String(last).removingPercentEncoding ?? String(last), components.count)
    }

    // ── search ──

    /// `value` as a LIKE pattern matching it as a substring, `%`, `_` and
    /// the escape character (`\`) taken literally.
    static func likePattern(_ value: String) -> String {
        var out = "%"
        for ch in value.lowercased() {
            if ch == "\\" || ch == "%" || ch == "_" { out.append("\\") }
            out.append(ch)
        }
        return out + "%"
    }

    /// One bound value.
    enum Bind {
        case int(Int64)
        case text(String)
    }

    /// The SQL and its parameters, built from fixed fragments only.
    struct Built {
        var from: String
        var whereSQL: String
        var binds: [Bind]
    }

    func build(_ q: MailDiskSearchQuery, mailboxIds: [Int64], withJoins: Bool) -> Built {
        var clauses = ["m.deleted = 0"]
        var binds: [Bind] = []
        clauses.append("m.mailbox IN (" + Array(repeating: "?", count: mailboxIds.count).joined(separator: ",") + ")")
        binds += mailboxIds.map { .int($0) }
        if let unread = q.unread { clauses.append("m.read = ?"); binds.append(.int(unread ? 0 : 1)) }
        if let flagged = q.flagged { clauses.append("m.flagged = ?"); binds.append(.int(flagged ? 1 : 0)) }
        if let since = q.since {
            // a NULL or 0 date_sent is no date: it never passes a range
            clauses.append("m.date_sent > 0 AND m.date_sent >= ?")
            binds.append(.int(Self.seconds(since, up: true)))
        }
        if let until = q.until {
            clauses.append("m.date_sent > 0 AND m.date_sent <= ?")
            binds.append(.int(Self.seconds(until, up: false)))
        }
        var needsSubject = withJoins
        var needsSender = withJoins
        if let from = q.from {
            needsSender = true
            clauses.append("bite_fold(\(Self.fromExpr)) LIKE ? ESCAPE '\\'")
            binds.append(.text(Self.likePattern(from)))
        }
        if let subject = q.subject {
            needsSubject = true
            clauses.append("bite_fold(\(Self.subjectExpr)) LIKE ? ESCAPE '\\'")
            binds.append(.text(Self.likePattern(subject)))
        }
        if let to = q.to {
            clauses.append("""
                EXISTS (SELECT 1 FROM recipients r JOIN addresses ra ON ra.ROWID = r.address \
                WHERE r.message = m.ROWID AND r.type = 0 AND bite_fold(ra.address) LIKE ? ESCAPE '\\')
                """)
            binds.append(.text(Self.likePattern(to)))
        }
        var from = "messages m"
        if needsSubject { from += " LEFT JOIN subjects s ON s.ROWID = m.subject" }
        if needsSender { from += " LEFT JOIN addresses a ON a.ROWID = m.sender" }
        return Built(from: from, whereSQL: clauses.joined(separator: " AND "), binds: binds)
    }

    /// The subject as Apple Events gives it, prefix and all ("Re: Invoice").
    static let subjectExpr = "COALESCE(m.subject_prefix, '') || COALESCE(s.subject, '')"
    /// The sender as shown: "Name <address>" with a display name, else the address.
    static let fromExpr = "CASE WHEN COALESCE(a.comment, '') = '' THEN COALESCE(a.address, '') "
        + "ELSE a.comment || ' <' || COALESCE(a.address, '') || '>' END"
    static let selectList = "m.ROWID, m.mailbox, \(subjectExpr), a.address, a.comment, m.date_sent, m.read, m.flagged"

    /// `d` as whole unix seconds, rounded up or down, clamped to about
    /// +-31,000 years (never a trap; NaN is 0).
    static func seconds(_ d: Date, up: Bool) -> Int64 {
        let t = d.timeIntervalSince1970
        guard !t.isNaN else { return 0 }
        let clamped = min(max(t, -1e12), 1e12)
        return Int64(up ? clamped.rounded(.up) : clamped.rounded(.down))
    }

    /// `bite_fold(x)`: x lowercased by Unicode rules, so LIKE (ASCII-only
    /// case folding on its own) compares non-ASCII text without case too.
    static func registerFold(_ db: OpaquePointer) {
        sqlite3_create_function_v2(db, "bite_fold", 1, SQLITE_UTF8 | SQLITE_DETERMINISTIC, nil, { ctx, _, argv in
            guard let v = argv?[0], sqlite3_value_type(v) != SQLITE_NULL, let p = sqlite3_value_text(v) else {
                sqlite3_result_null(ctx)
                return
            }
            sqlite3_result_text(ctx, String(cString: p).lowercased(), -1, unsafeBitCast(-1, to: sqlite3_destructor_type.self))
        }, nil, nil, nil)
    }

    /// The query a search runs for the page of messages, for a plan to be
    /// read from.
    func pageSQL(_ built: Built) -> String {
        "SELECT \(Self.selectList) FROM \(built.from) WHERE \(built.whereSQL) "
            + "ORDER BY m.date_sent DESC, m.ROWID DESC LIMIT ? OFFSET ?"
    }

    /// The one mailbox a query names, as Apple Events' `findMailbox` picks
    /// it: the first match in account order (mailbox ROWID order stands for
    /// account order). With no `mailbox` the default is a top-level INBOX; a
    /// named mailbox matches by its last decoded path component, a top-level
    /// one before a nested one. A named `account` scopes the match to that
    /// account. Never a union of accounts. An empty list when none matches.
    func targetMailboxes(_ db: OpaquePointer, _ budget: MailDiskBudget, _ q: MailDiskSearchQuery) throws -> [Int64] {
        let boxes = try mailboxRows(db)
        let wanted = q.mailbox ?? "INBOX"
        var candidates = boxes.filter { $0.name.caseInsensitiveCompare(wanted) == .orderedSame }
        if q.mailbox == nil { candidates = candidates.filter { $0.depth == 1 } }
        candidates = candidates.filter { $0.depth == 1 } + candidates.filter { $0.depth != 1 }
        guard let account = q.account else { return candidates.first.map { [$0.rowid] } ?? [] }
        let names = try accountNames(Set(candidates.map { $0.account }), budget: budget)
        if let hit = candidates.first(where: {
            names[$0.account]?.name.caseInsensitiveCompare(account) == .orderedSame
        }) { return [hit.rowid] }
        // the account asked for may be one that does not resolve
        if candidates.contains(where: { names[$0.account] == nil }) { throw MailDiskReadError.accountNamesUnavailable }
        return []
    }

    func runSearch(_ db: OpaquePointer, _ budget: MailDiskBudget, _ q: MailDiskSearchQuery) throws -> MailDiskSearchResult {
        let boxes = try mailboxRows(db)
        let ids = try targetMailboxes(db, budget, q)
        let nameById = Dictionary(boxes.map { ($0.rowid, $0.name) }, uniquingKeysWith: { a, _ in a })
        guard !ids.isEmpty else { return MailDiskSearchResult(messages: [], count: q.skipCount ? nil : 0) }
        let limit = max(0, min(q.limit, Self.maxLimit))
        let skip = max(0, q.skip)

        let page = build(q, mailboxIds: ids, withJoins: true)
        var rows: [MailDiskMessage] = []
        if limit > 0 {
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            guard sqlite3_prepare_v2(db, pageSQL(page), -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
            try bind(stmt, page.binds + [.int(Int64(limit)), .int(Int64(skip))])
            while true {
                let rc = sqlite3_step(stmt)
                if rc == SQLITE_DONE { break }
                guard rc == SQLITE_ROW else { throw MailDiskReadError.queryError }
                let address = text(stmt, 3) ?? ""
                let comment = text(stmt, 4) ?? ""
                rows.append(MailDiskMessage(
                    id: String(sqlite3_column_int64(stmt, 0)),
                    mailbox: nameById[sqlite3_column_int64(stmt, 1)] ?? "",
                    subject: String((text(stmt, 2) ?? "").prefix(Self.maxText)),
                    from: String((comment.isEmpty ? address : "\(comment) <\(address)>").prefix(Self.maxText)),
                    date: sqlite3_column_int64(stmt, 5) > 0
                        ? Date(timeIntervalSince1970: TimeInterval(sqlite3_column_int64(stmt, 5))) : nil,
                    read: sqlite3_column_int64(stmt, 6) != 0,
                    flagged: sqlite3_column_int64(stmt, 7) != 0,
                    to: []))
            }
        }
        let recipients = try toRecipients(db, rows.compactMap { Int64($0.id) })
        let messages = rows.map { m in
            MailDiskMessage(id: m.id, mailbox: m.mailbox, subject: m.subject, from: m.from, date: m.date,
                            read: m.read, flagged: m.flagged, to: recipients[Int64(m.id) ?? 0] ?? [])
        }

        var count: Int?
        if !q.skipCount {
            let counted = build(q, mailboxIds: ids, withJoins: false)
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            let sql = "SELECT COUNT(*) FROM \(counted.from) WHERE \(counted.whereSQL)"
            guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
            try bind(stmt, counted.binds)
            guard sqlite3_step(stmt) == SQLITE_ROW else { throw MailDiskReadError.queryError }
            count = Int(sqlite3_column_int64(stmt, 0))
        }
        return MailDiskSearchResult(messages: messages, count: count)
    }

    /// The To addresses of the given messages, in the order Mail holds them.
    func toRecipients(_ db: OpaquePointer, _ ids: [Int64]) throws -> [Int64: [String]] {
        guard !ids.isEmpty else { return [:] }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let sql = "SELECT r.message, ra.address FROM recipients r JOIN addresses ra ON ra.ROWID = r.address "
            + "WHERE r.type = 0 AND r.message IN (" + Array(repeating: "?", count: ids.count).joined(separator: ",")
            + ") ORDER BY r.message, r.position, r.ROWID"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
        try bind(stmt, ids.map { .int($0) })
        var out: [Int64: [String]] = [:]
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { break }
            guard rc == SQLITE_ROW else { throw MailDiskReadError.queryError }
            if let address = text(stmt, 1), !address.isEmpty { out[sqlite3_column_int64(stmt, 0), default: []].append(address) }
        }
        return out
    }

    // ── sqlite helpers ──

    private func bind(_ stmt: OpaquePointer?, _ values: [Bind], as error: MailDiskReadError = .queryError) throws {
        let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
        for (i, value) in values.enumerated() {
            let rc: Int32
            switch value {
            case .int(let v): rc = sqlite3_bind_int64(stmt, Int32(i + 1), v)
            case .text(let s): rc = sqlite3_bind_text(stmt, Int32(i + 1), s, -1, transient)
            }
            guard rc == SQLITE_OK else { throw error }
        }
    }

    private func text(_ stmt: OpaquePointer?, _ column: Int32) -> String? {
        guard sqlite3_column_type(stmt, column) != SQLITE_NULL, let ptr = sqlite3_column_text(stmt, column) else { return nil }
        return String(cString: ptr)
    }
}
