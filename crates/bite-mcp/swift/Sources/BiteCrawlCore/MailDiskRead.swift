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

/// Where the reader looks and how it is bounded; a test points `home` at a
/// fixture folder so the real `~/Library/Mail` is never touched.
public struct MailDiskReadSource {
    public var home: String
    /// The Accounts database; nil is `<home>/Library/Accounts/Accounts4.sqlite`.
    public var accountsDatabase: String?
    public var mailRunning: () -> Bool
    public var deadlineMs: Int
    public var clock: () -> UInt64

    public init(home: String = MailDisk.home(), accountsDatabase: String? = nil,
                mailRunning: @escaping () -> Bool = { MailDisk.isMailRunning() },
                deadlineMs: Int = MailDisk.deadlineMs,
                clock: @escaping () -> UInt64 = { DispatchTime.now().uptimeNanoseconds }) {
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
    public let subject: String
    /// "Name <address>" when a display name exists, else the address.
    public let from: String
    /// messages.date_sent, read as unix seconds.
    public let date: Date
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

    // ── public API ──

    public func accounts() throws -> [MailDiskAccount] {
        try withEnvelope { db, budget in
            let boxes = try mailboxRows(db)
            let names = try accountNames(Set(boxes.map { $0.account }), budget: budget)
            return names.values.map { MailDiskAccount(name: $0.name, email: $0.email) }
                .sorted { ($0.name.lowercased(), $0.email) < ($1.name.lowercased(), $1.email) }
        }
    }

    public func mailboxes(account: String? = nil) throws -> [MailDiskMailbox] {
        try withEnvelope { db, budget in
            let boxes = try mailboxRows(db)
            let names = try accountNames(Set(boxes.map { $0.account }), budget: budget)
            var out: [MailDiskMailbox] = []
            for box in boxes {
                guard let acct = names[box.account]?.name else { throw MailDiskReadError.accountNamesUnavailable }
                if let account, acct.caseInsensitiveCompare(account) != .orderedSame { continue }
                out.append(MailDiskMailbox(name: box.name, account: acct, unread: box.unread))
            }
            return out
        }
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
            let examined = MailDisk.examine(opened.db, schema: false, layouts: MailDiskLayout.known, budget: budget)
            guard examined.state == .ready else {
                if opened.immutable { immutableAllowed = false; continue }
                throw MailDiskReadError.unknownSchema
            }
            let result = try body(opened.db, budget)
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

    /// The name and address of each UUID, from the Accounts database; throws
    /// `accountNamesUnavailable` when it cannot be read or a UUID has no row.
    func accountNames(_ uuids: Set<String>, budget: MailDiskBudget) throws -> [String: AccountRow] {
        let path = source.accountsPath
        var info = stat()
        guard stat(path, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
              case .success(let opened) = MailDisk.connect(path, mailRunning: source.mailRunning, budget: budget)
        else { throw MailDiskReadError.accountNamesUnavailable }
        defer { sqlite3_close_v2(opened.db) }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(opened.db, "SELECT ZIDENTIFIER, ZACCOUNTDESCRIPTION, ZUSERNAME FROM ZACCOUNT",
                                 -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.accountNamesUnavailable }
        var byId: [String: AccountRow] = [:]
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { break }
            guard rc == SQLITE_ROW else { throw MailDiskReadError.accountNamesUnavailable }
            guard let id = text(stmt, 0), let name = text(stmt, 1), !name.isEmpty else { continue }
            byId[id.uppercased()] = AccountRow(name: name, email: text(stmt, 2) ?? "")
        }
        var out: [String: AccountRow] = [:]
        for uuid in uuids {
            guard let row = byId[uuid.uppercased()] else { throw MailDiskReadError.accountNamesUnavailable }
            out[uuid] = row
        }
        return out
    }

    // ── mailboxes ──

    struct MailboxRow {
        let rowid: Int64
        let account: String
        let name: String
        let unread: Int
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
                                  name: parts.name, unread: Int(sqlite3_column_int64(stmt, 2))))
        }
        return out
    }

    /// `<scheme>://<account>/<path>` as the account id and the last decoded
    /// path component; nil for a url with no account or no path.
    static func split(url: String) -> (account: String, name: String)? {
        guard let schemeEnd = url.range(of: "://") else { return nil }
        let rest = url[schemeEnd.upperBound...]
        guard let slash = rest.firstIndex(of: "/") else { return nil }
        let account = String(rest[..<slash])
        let components = rest[rest.index(after: slash)...].split(separator: "/", omittingEmptySubsequences: true)
        guard !account.isEmpty, let last = components.last else { return nil }
        return (account, String(last).removingPercentEncoding ?? String(last))
    }

    // ── search ──

    /// `value` as a LIKE pattern matching it as a substring, `%`, `_` and
    /// the escape character (`\`) taken literally.
    static func likePattern(_ value: String) -> String {
        var out = "%"
        for ch in value {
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
        if let since = q.since { clauses.append("m.date_sent >= ?"); binds.append(.int(Int64(since.timeIntervalSince1970.rounded(.down)))) }
        if let until = q.until { clauses.append("m.date_sent <= ?"); binds.append(.int(Int64(until.timeIntervalSince1970.rounded(.down)))) }
        var needsSubject = withJoins
        var needsSender = withJoins
        if let from = q.from {
            needsSender = true
            clauses.append("(a.address LIKE ? ESCAPE '\\' OR a.comment LIKE ? ESCAPE '\\')")
            binds += [.text(Self.likePattern(from)), .text(Self.likePattern(from))]
        }
        if let subject = q.subject {
            needsSubject = true
            clauses.append("s.subject LIKE ? ESCAPE '\\'")
            binds.append(.text(Self.likePattern(subject)))
        }
        if let to = q.to {
            clauses.append("""
                EXISTS (SELECT 1 FROM recipients r JOIN addresses ra ON ra.ROWID = r.address \
                WHERE r.message = m.ROWID AND r.type = 0 AND ra.address LIKE ? ESCAPE '\\')
                """)
            binds.append(.text(Self.likePattern(to)))
        }
        var from = "messages m"
        if needsSubject { from += " LEFT JOIN subjects s ON s.ROWID = m.subject" }
        if needsSender { from += " LEFT JOIN addresses a ON a.ROWID = m.sender" }
        return Built(from: from, whereSQL: clauses.joined(separator: " AND "), binds: binds)
    }

    static let selectList = "m.ROWID, m.mailbox, s.subject, a.address, a.comment, m.date_sent, m.read, m.flagged"

    /// The query a search runs for the page of messages, for a plan to be
    /// read from.
    func pageSQL(_ built: Built) -> String {
        "SELECT \(Self.selectList) FROM \(built.from) WHERE \(built.whereSQL) "
            + "ORDER BY m.date_sent DESC, m.ROWID DESC LIMIT ? OFFSET ?"
    }

    /// The mailboxes a query names: by name (default INBOX) and account.
    func targetMailboxes(_ db: OpaquePointer, _ budget: MailDiskBudget, _ q: MailDiskSearchQuery) throws -> [Int64] {
        let boxes = try mailboxRows(db)
        let wanted = q.mailbox ?? "INBOX"
        var chosen = boxes.filter { $0.name.caseInsensitiveCompare(wanted) == .orderedSame }
        if let account = q.account {
            let names = try accountNames(Set(boxes.map { $0.account }), budget: budget)
            chosen = chosen.filter { names[$0.account]?.name.caseInsensitiveCompare(account) == .orderedSame }
        }
        return chosen.map { $0.rowid }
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
                    subject: text(stmt, 2) ?? "",
                    from: comment.isEmpty ? address : "\(comment) <\(address)>",
                    date: Date(timeIntervalSince1970: TimeInterval(sqlite3_column_int64(stmt, 5))),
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

    private func bind(_ stmt: OpaquePointer?, _ values: [Bind]) throws {
        let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
        for (i, value) in values.enumerated() {
            let rc: Int32
            switch value {
            case .int(let v): rc = sqlite3_bind_int64(stmt, Int32(i + 1), v)
            case .text(let s): rc = sqlite3_bind_text(stmt, Int32(i + 1), s, -1, transient)
            }
            guard rc == SQLITE_OK else { throw MailDiskReadError.queryError }
        }
    }

    private func text(_ stmt: OpaquePointer?, _ column: Int32) -> String? {
        guard sqlite3_column_type(stmt, column) != SQLITE_NULL, let ptr = sqlite3_column_text(stmt, column) else { return nil }
        return String(cString: ptr)
    }
}
