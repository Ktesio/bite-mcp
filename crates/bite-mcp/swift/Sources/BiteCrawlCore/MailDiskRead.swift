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
// ZACCOUNT, ZIDENTIFIER = that UUID; a child row's empty name or address is
// its parent row's, and a name still empty is the username), opened the
// same read-only way. When it cannot be read, or holds no row for a UUID
// that is needed, the reader fails with `accountNamesUnavailable` and
// invents nothing.
//
// Gmail's label mailboxes (INBOX and user labels) keep their messages in
// the source mailbox (All Mail); membership is a row of the optional
// `labels` table (`hasLabels`). A search of a named mailbox includes the
// messages labelled into it, each once and reported under that mailbox; a
// search of every mailbox lists each message once, under its own.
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
    /// The name of the account the mailbox belongs to (the Accounts
    /// database's); "" when it is not known.
    public let account: String

    public init(id: String, mailbox: String, subject: String, from: String, date: Date?, read: Bool,
                flagged: Bool, to: [String], account: String = "") {
        self.id = id
        self.mailbox = mailbox
        self.subject = subject
        self.from = from
        self.date = date
        self.read = read
        self.flagged = flagged
        self.to = to
        self.account = account
    }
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
    /// Every message that matches (not just the page); nil when `skipCount`,
    /// or when the count ran out of the time budget after the page was read
    /// (`countStopped`).
    public let count: Int?
    /// The page was read but its count was given up at the deadline: more
    /// may match than the page holds.
    public let countStopped: Bool

    public init(messages: [MailDiskMessage], count: Int?, countStopped: Bool = false) {
        self.messages = messages
        self.count = count
        self.countStopped = countStopped
    }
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

    /// The label mailboxes (Gmail's INBOX and user labels) the message with
    /// this row id is labelled into, by their name and account id, in
    /// mailbox ROWID order; empty when the database has no `labels` table
    /// or the message no label (see `hasLabels`).
    public func labelMailboxes(rowid: Int64) throws -> [(name: String, accountID: String)] {
        try withEnvelope { db, _ in
            guard try Self.hasLabels(db) else { return [] }
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            let sql = "SELECT b.url FROM labels l JOIN mailboxes b ON b.ROWID = l.mailbox_id "
                + "WHERE l.message_id = ? ORDER BY b.ROWID"
            guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
            try bind(stmt, [.int(rowid)])
            var out: [(name: String, accountID: String)] = []
            while true {
                let rc = sqlite3_step(stmt)
                if rc == SQLITE_DONE { break }
                guard rc == SQLITE_ROW else { throw MailDiskReadError.queryError }
                if let url = text(stmt, 0), let parts = Self.split(url: url) { out.append((parts.name, parts.account)) }
            }
            return out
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
    ///
    /// A mail account is often a child row of another account (an IMAP
    /// child of a Google or iCloud account: ZPARENTACCOUNT = the parent's
    /// Z_PK) whose description and username live on the parent. Each of the
    /// two is taken from the parent, one level up, when the row's own is
    /// NULL or empty (asm-zqdg8p), and with no description on either the
    /// username names the account, so an account that has a row is never
    /// dropped. The parent column is optional and asked at run time
    /// (`parentedAccountSQL` fails to prepare without it, and the row stands
    /// alone). A row that names itself as parent gains nothing. Unresolved
    /// is a UUID with no row, or a row (and parent) with no description and
    /// no username.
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
        // the parent link is asked at run time by preparing the statement
        // that uses it: a table without ZPARENTACCOUNT (or Z_PK) fails to
        // prepare, which runs nothing, and the plain one is used from then on
        var parented = true
        for start in stride(from: 0, to: wanted.count, by: 400) {
            let chunk = Array(wanted[start..<min(start + 400, wanted.count)])
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            let marks = Array(repeating: "?", count: chunk.count).joined(separator: ",") + ")"
            if parented && sqlite3_prepare_v2(opened.db, Self.parentedAccountSQL + marks, -1, &stmt, nil) != SQLITE_OK {
                sqlite3_finalize(stmt); stmt = nil
                parented = false
            }
            if !parented {
                guard sqlite3_prepare_v2(opened.db, Self.plainAccountSQL + marks, -1, &stmt, nil) == SQLITE_OK else {
                    throw MailDiskReadError.accountNamesUnavailable
                }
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

    /// A row's name and address, the IN list following. The name is the
    /// first non-empty of its own description, its parent's (one level,
    /// never itself), its own username, its parent's; the address is its
    /// own username, else its parent's.
    static let parentedAccountSQL = "SELECT c.ZIDENTIFIER, COALESCE(NULLIF(c.ZACCOUNTDESCRIPTION, ''), "
        + "NULLIF(p.ZACCOUNTDESCRIPTION, ''), NULLIF(c.ZUSERNAME, ''), p.ZUSERNAME), "
        + "COALESCE(NULLIF(c.ZUSERNAME, ''), p.ZUSERNAME) FROM ZACCOUNT c "
        + "LEFT JOIN ZACCOUNT p ON p.Z_PK = c.ZPARENTACCOUNT AND p.Z_PK <> c.Z_PK "
        + "WHERE UPPER(c.ZIDENTIFIER) IN ("
    /// A row's name (its description, else its username) and address, for
    /// a table with no parent link.
    static let plainAccountSQL = "SELECT ZIDENTIFIER, COALESCE(NULLIF(ZACCOUNTDESCRIPTION, ''), ZUSERNAME), ZUSERNAME "
        + "FROM ZACCOUNT WHERE UPPER(ZIDENTIFIER) IN ("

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

    /// With `labelled`, the messages labelled into `mailboxIds` (the
    /// `labels` table, see `hasLabels`) that are not physically in one of
    /// `physical` (default `mailboxIds`): `labels l` leads, its mailbox_id
    /// bounds the read, and each message joins by its row id. A message is
    /// then counted once beside the physical rows of the same mailboxes.
    func build(_ q: MailDiskSearchQuery, mailboxIds: [Int64], withJoins: Bool, labelled: Bool = false,
               physical: [Int64]? = nil) -> Built {
        var clauses = ["m.deleted = 0"]
        var binds: [Bind] = []
        func list(_ n: Int) -> String { "(" + Array(repeating: "?", count: n).joined(separator: ",") + ")" }
        if labelled {
            let excluded = physical ?? mailboxIds
            clauses.append("l.mailbox_id IN " + list(mailboxIds.count))
            binds += mailboxIds.map { .int($0) }
            clauses.append("m.mailbox NOT IN " + list(excluded.count))
            binds += excluded.map { .int($0) }
        } else {
            clauses.append("m.mailbox IN " + list(mailboxIds.count))
            binds += mailboxIds.map { .int($0) }
        }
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
        // CROSS JOIN keeps `labels` the outer loop (SQLite never reorders it)
        var from = labelled ? "labels l CROSS JOIN messages m ON m.ROWID = l.message_id" : "messages m"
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

    /// The mailboxes a query covers (asm-pc2kwm), in ROWID order. With no
    /// `mailbox`, every mailbox of every account; a named mailbox is every
    /// mailbox of that name (its last decoded path component, without case,
    /// at any depth) in every account. A named `account` keeps that
    /// account's only. A mailbox whose account the Accounts database does not
    /// name (an orphan) is left out, so it never turns a search into a
    /// failure; only when `account` is given and nothing else matched is the
    /// answer `accountNamesUnavailable`, since the account asked for may be
    /// that one. When mailboxes exist and no account at all resolves, the
    /// names are unavailable too (nothing is invented, as in the crawl). An
    /// empty list when none matches. The Apple Events path still searches
    /// one mailbox.
    func targetMailboxes(_ db: OpaquePointer, _ budget: MailDiskBudget, _ q: MailDiskSearchQuery) throws -> [Int64] {
        try targets(db, budget, q).ids
    }

    /// `targetMailboxes` and the account name of every mailbox that resolves.
    func targets(_ db: OpaquePointer, _ budget: MailDiskBudget, _ q: MailDiskSearchQuery) throws
        -> (ids: [Int64], accountByBox: [Int64: String]) {
        let boxes = try mailboxRows(db)
        guard !boxes.isEmpty else { return ([], [:]) }
        let names = try accountNames(Set(boxes.map { $0.account }), budget: budget)
        if names.isEmpty { throw MailDiskReadError.accountNamesUnavailable }
        var accountByBox: [Int64: String] = [:]
        for box in boxes { if let name = names[box.account]?.name { accountByBox[box.rowid] = name } }
        var candidates = boxes
        if let wanted = q.mailbox {
            candidates = candidates.filter { $0.name.caseInsensitiveCompare(wanted) == .orderedSame }
        }
        let resolved = candidates.filter { names[$0.account] != nil }
        guard let account = q.account else { return (resolved.map(\.rowid), accountByBox) }
        let hits = resolved.filter { names[$0.account]?.name.caseInsensitiveCompare(account) == .orderedSame }
        // the account asked for may be one that does not resolve
        if hits.isEmpty && resolved.count < candidates.count { throw MailDiskReadError.accountNamesUnavailable }
        return (hits.map(\.rowid), accountByBox)
    }

    /// Whether the database has Mail's `labels` table (`message_id`,
    /// `mailbox_id`): a message of a label mailbox (Gmail's INBOX and user
    /// labels) stays in its source mailbox (All Mail), and its membership of
    /// the label is a row there (labels.message_id = messages.ROWID,
    /// labels.mailbox_id = mailboxes.ROWID). Optional and asked at run time,
    /// never a required column of a layout: without it no message is
    /// labelled. One statement; nothing is read but names.
    static func hasLabels(_ db: OpaquePointer) throws -> Bool {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let sql = "SELECT COUNT(*) FROM pragma_table_info('labels') WHERE name IN ('message_id', 'mailbox_id')"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK,
              sqlite3_step(stmt) == SQLITE_ROW else { throw MailDiskReadError.queryError }
        return sqlite3_column_int64(stmt, 0) == 2
    }

    /// One statement of a page: what it selects and the mailbox its rows
    /// are reported under (nil: each row's own).
    struct PageSource {
        let built: Built
        let reportAs: Int64?
    }

    /// The statements a page is read from. Each target mailbox's own rows,
    /// through its (mailbox, date_sent) index range; and, for a named
    /// mailbox only, the rows labelled into it (`hasLabels`) that are not
    /// physically in a target, reported under the label mailbox asked for.
    /// A search with no `mailbox` stays one row per message under its
    /// physical mailbox: All Mail holds every Gmail message already.
    func pageSources(_ q: MailDiskSearchQuery, ids: [Int64], labels: Bool) -> [PageSource] {
        var sources = ids.map { PageSource(built: build(q, mailboxIds: [$0], withJoins: true), reportAs: nil) }
        if labels {
            sources += ids.map {
                PageSource(built: build(q, mailboxIds: [$0], withJoins: true, labelled: true, physical: ids), reportAs: $0)
            }
        }
        return sources
    }

    func runSearch(_ db: OpaquePointer, _ budget: MailDiskBudget, _ q: MailDiskSearchQuery) throws -> MailDiskSearchResult {
        let boxes = try mailboxRows(db)
        let (ids, accountByBox) = try targets(db, budget, q)
        let nameById = Dictionary(boxes.map { ($0.rowid, $0.name) }, uniquingKeysWith: { a, _ in a })
        guard !ids.isEmpty else { return MailDiskSearchResult(messages: [], count: q.skipCount ? nil : 0) }
        let limit = max(0, min(q.limit, Self.maxLimit))
        let skip = max(0, q.skip)
        let labels = q.mailbox != nil ? try Self.hasLabels(db) : false
        let sources = pageSources(q, ids: ids, labels: labels)

        var rows: [MailDiskMessage] = []
        if limit > 0 {
            if sources.count == 1 {
                rows = try pageRows(db, sources[0], limit: limit, skip: skip, names: nameById,
                                    accounts: accountByBox).map(\.message)
            } else {
                // Several statements: each one's newest `skip + limit`, merged here,
                // each message once (a message labelled into two of the mailboxes
                // comes back from both). One statement over all of them would sort
                // every message of every mailbox to find the page (asm-pc2kwm); this
                // reads at most `skip + limit` rows of each.
                var merged: [PageRow] = []
                for source in sources {
                    merged += try pageRows(db, source, limit: skip + limit, skip: 0, names: nameById,
                                           accounts: accountByBox)
                }
                merged.sort { ($0.dateSent, $0.rowid) > ($1.dateSent, $1.rowid) }
                var seen = Set<Int64>()
                rows = merged.filter { seen.insert($0.rowid).inserted }.dropFirst(skip).prefix(limit).map(\.message)
            }
        }
        let recipients = try toRecipients(db, rows.compactMap { Int64($0.id) })
        let messages = rows.map { m in
            MailDiskMessage(id: m.id, mailbox: m.mailbox, subject: m.subject, from: m.from, date: m.date,
                            read: m.read, flagged: m.flagged, to: recipients[Int64(m.id) ?? 0] ?? [],
                            account: m.account)
        }

        guard !q.skipCount else { return MailDiskSearchResult(messages: messages, count: nil) }
        // The physical rows, and the labelled rows not physically in a target:
        // no message is in both, and COUNT(DISTINCT) counts one labelled into
        // two of them once.
        var counts = [("COUNT(*)", build(q, mailboxIds: ids, withJoins: false))]
        if labels { counts.append(("COUNT(DISTINCT m.ROWID)", build(q, mailboxIds: ids, withJoins: false, labelled: true))) }
        var total = 0
        for (what, counted) in counts {
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            let sql = "SELECT \(what) FROM \(counted.from) WHERE \(counted.whereSQL)"
            guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
            try bind(stmt, counted.binds)
            guard sqlite3_step(stmt) == SQLITE_ROW else {
                // the page is read: a count given up at the deadline leaves the
                // total unknown, not the search failed
                if budget.expired { return MailDiskSearchResult(messages: messages, count: nil, countStopped: true) }
                throw MailDiskReadError.queryError
            }
            total += Int(sqlite3_column_int64(stmt, 0))
        }
        return MailDiskSearchResult(messages: messages, count: total)
    }

    /// One row of a page with the keys it is ordered by: `date_sent` (NULL
    /// below every number, as SQLite orders it) and the row id.
    struct PageRow {
        let message: MailDiskMessage
        let dateSent: Int64
        let rowid: Int64
    }

    /// The page `source` selects, newest first, without recipients; each
    /// row under its own mailbox, or the one `source` reports it as, with
    /// that mailbox's account name.
    func pageRows(_ db: OpaquePointer, _ source: PageSource, limit: Int, skip: Int,
                  names nameById: [Int64: String], accounts accountByBox: [Int64: String]) throws -> [PageRow] {
        let built = source.built
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, pageSQL(built), -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
        try bind(stmt, built.binds + [.int(Int64(limit)), .int(Int64(skip))])
        var rows: [PageRow] = []
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { break }
            guard rc == SQLITE_ROW else { throw MailDiskReadError.queryError }
            let address = text(stmt, 3) ?? ""
            let comment = text(stmt, 4) ?? ""
            let rowid = sqlite3_column_int64(stmt, 0)
            let sent = sqlite3_column_int64(stmt, 5)
            let box = source.reportAs ?? sqlite3_column_int64(stmt, 1)
            rows.append(PageRow(
                message: MailDiskMessage(
                    id: String(rowid),
                    mailbox: nameById[box] ?? "",
                    subject: String((text(stmt, 2) ?? "").prefix(Self.maxText)),
                    from: String((comment.isEmpty ? address : "\(comment) <\(address)>").prefix(Self.maxText)),
                    date: sent > 0 ? Date(timeIntervalSince1970: TimeInterval(sent)) : nil,
                    read: sqlite3_column_int64(stmt, 6) != 0,
                    flagged: sqlite3_column_int64(stmt, 7) != 0,
                    to: [],
                    account: accountByBox[box] ?? ""),
                dateSent: sqlite3_column_type(stmt, 5) == SQLITE_NULL ? Int64.min : sent,
                rowid: rowid))
        }
        return rows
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
