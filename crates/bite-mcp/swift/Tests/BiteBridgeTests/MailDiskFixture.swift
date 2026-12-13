import XCTest
import SQLite3
@testable import BiteCrawlCore

/// Fixture Mail databases in a temporary HOME, shared by the reader tests
/// and the helper RPC tests (never the real ~/Library/Mail). The tables and
/// columns are the ones a read-only probe measured on a macOS 27 Mac
/// (layout `envelope-v1`).
enum MailDiskFixture {
    static let uuidA = "AAAAAAAA-0000-4000-8000-00000000000A"
    static let uuidB = "BBBBBBBB-0000-4000-8000-00000000000B"
    static let t0: Int64 = 1_700_000_000

    // ── fixtures ──

    static func dataDir(_ home: URL) -> URL {
        home.appendingPathComponent("Library/Mail/V10/MailData", isDirectory: true)
    }
    static func dbURL(_ home: URL) -> URL { dataDir(home).appendingPathComponent("Envelope Index") }
    static func accountsURL(_ home: URL) -> URL {
        home.appendingPathComponent("Library/Accounts/Accounts4.sqlite")
    }

    static func exec(_ db: OpaquePointer?, _ sql: String, file: StaticString = #filePath, line: UInt = #line) {
        var err: UnsafeMutablePointer<CChar>?
        let rc = sqlite3_exec(db, sql, nil, nil, &err)
        XCTAssertEqual(rc, SQLITE_OK, err.map { String(cString: $0) } ?? "", file: file, line: line)
        sqlite3_free(err)
    }

    /// The tables and columns of the real layout, as measured; the indexes
    /// are an assumption (Mail's own are not known): one on
    /// messages(mailbox, date_sent), one on messages(mailbox, read) and
    /// one on recipients(message). A fixture's own trigger gives every row
    /// inserted without a `global_message_id` a stored Message-ID,
    /// `messageID(_:)` of its uid (its row id when it has none), which is
    /// what `putEmlx` writes into a file by default.
    static let schema = """
        CREATE TABLE messages (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, message_id INTEGER, global_message_id INTEGER,
            remote_id INTEGER, document_id TEXT, sender INTEGER, subject_prefix TEXT, subject INTEGER, summary INTEGER,
            date_sent INTEGER, date_received INTEGER, mailbox INTEGER, remote_mailbox INTEGER, flags INTEGER,
            read INTEGER, flagged INTEGER, deleted INTEGER, size INTEGER, conversation_id INTEGER,
            date_last_viewed INTEGER, list_id_hash INTEGER, unsubscribe_type INTEGER, searchable_message INTEGER,
            brand_indicator INTEGER, display_date INTEGER, flag_color INTEGER, is_urgent INTEGER, color TEXT,
            type INTEGER, fuzzy_ancestor INTEGER, automated_conversation INTEGER, root_status INTEGER);
        CREATE TABLE mailboxes (ROWID INTEGER PRIMARY KEY, url TEXT, total_count INTEGER, unread_count INTEGER,
            deleted_count INTEGER, unseen_count INTEGER, unread_count_adjusted_for_duplicates INTEGER,
            change_identifier TEXT, source INTEGER, alleged_change_identifier TEXT);
        CREATE TABLE subjects (ROWID INTEGER PRIMARY KEY, subject TEXT);
        CREATE TABLE addresses (ROWID INTEGER PRIMARY KEY, address TEXT, comment TEXT);
        CREATE TABLE recipients (ROWID INTEGER PRIMARY KEY, message INTEGER, address INTEGER, type INTEGER, position INTEGER);
        CREATE TABLE summaries (ROWID INTEGER PRIMARY KEY, summary TEXT);
        CREATE TABLE sender_addresses (address INTEGER, sender INTEGER);
        CREATE TABLE message_global_data (ROWID INTEGER PRIMARY KEY, message_id INTEGER, message_id_header TEXT);
        CREATE INDEX messages_mailbox_date_sent ON messages(mailbox, date_sent);
        CREATE INDEX messages_mailbox_read ON messages(mailbox, read);
        CREATE INDEX recipients_message ON recipients(message);
        CREATE TRIGGER global_of_row AFTER INSERT ON messages WHEN NEW.global_message_id IS NULL
        BEGIN
            INSERT OR REPLACE INTO message_global_data (ROWID, message_id, message_id_header)
                VALUES (NEW.ROWID, NEW.ROWID, '<fixture-' || COALESCE(NEW.remote_id, NEW.ROWID) || '@bite.test>');
            UPDATE messages SET global_message_id = NEW.ROWID WHERE ROWID = NEW.ROWID;
        END;
        """

    /// The Message-ID the fixture stores for the row whose uid (or row id) is `number`.
    static func messageID(_ number: Int64) -> String { "<fixture-\(number)@bite.test>" }

    static func openRW(_ url: URL) -> OpaquePointer? {
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(url.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        return db
    }

    /// The small fixture with known rows (see the comments on each test).
    @discardableResult
    static func makeFixture(_ home: URL, journal: String = "DELETE") throws -> URL {
        try FileManager.default.createDirectory(at: Self.dataDir(home), withIntermediateDirectories: true)
        let url = Self.dbURL(home)
        let db = openRW(url)
        defer { sqlite3_close_v2(db) }
        Self.exec(db, "PRAGMA journal_mode=\(journal)")
        Self.exec(db, Self.schema)
        let t = Self.t0
        Self.exec(db, """
            INSERT INTO mailboxes (ROWID, url, unread_count) VALUES
                (1, 'imap://\(Self.uuidA)/INBOX', 2),
                (2, 'imap://\(Self.uuidA)/%5BGmail%5D/Sent%20Mail', 0),
                (3, 'imap://\(Self.uuidB)/INBOX', 1),
                (4, 'imap://\(Self.uuidA)/Archive', 0),
                (5, 'imap://\(Self.uuidA)/Projects/INBOX', 0),
                (6, 'imap://olduser@host.example/INBOX', 0),
                (7, 'imap://\(Self.uuidA)/Intl', 0);
            INSERT INTO addresses (ROWID, address, comment) VALUES
                (1, 'alice@example.com', 'Alice Smith'), (2, 'bob@example.com', NULL),
                (3, 'carol@example.com', 'Carol'), (4, 'dave@example.com', 'Dave D'), (5, 'me@example.com', NULL),
                (6, 'jm@example.com', 'Jörg Müller'), (7, 'bob2@example.com', 'Bob');
            INSERT INTO subjects (ROWID, subject) VALUES
                (1, 'Quarterly Report'), (2, 'Lunch 100% off'), (3, 'quarterly REPORT'), (4, 'Deleted one'),
                (5, 'Sent thing'), (6, 'Personal note'), (7, 'a_c literal'), (8, 'abc thing'), (9, '1000 reasons'), (10, 'Nested'), (11, 'Orphan'), (12, 'Grüße von Müller'), (13, 'No date'),
                (14, hex(zeroblob(1500)));
            CREATE TRIGGER uid_of_row AFTER INSERT ON messages WHEN NEW.remote_id IS NULL
            BEGIN UPDATE messages SET remote_id = NEW.ROWID WHERE ROWID = NEW.ROWID; END;
            INSERT INTO messages (ROWID, subject, subject_prefix, sender, date_sent, date_received, mailbox, read, flagged, deleted) VALUES
                (1, 1, NULL, 1, \(t + 100), \(t + 101), 1, 0, 0, 0),
                (2, 2, NULL, 2, \(t + 200), \(t + 201), 1, 1, 1, 0),
                (3, 3, 'Re: ', 1, \(t + 300), \(t + 301), 1, 0, 1, 0),
                (4, 4, NULL, 1, \(t + 400), \(t + 401), 1, 0, 0, 1),
                (5, 5, NULL, 5, \(t + 250), \(t + 251), 2, 1, 0, 0),
                (6, 6, NULL, 4, \(t + 150), \(t + 151), 3, 0, 0, 0),
                (7, 7, NULL, 3, \(t + 50), \(t + 51), 1, 1, 0, 0),
                (8, 8, NULL, 3, \(t + 60), \(t + 61), 1, 1, 0, 0),
                (9, 9, NULL, 3, \(t + 70), \(t + 71), 1, 1, 0, 0),
                (10, 10, NULL, 1, \(t + 500), \(t + 501), 5, 0, 0, 0),
                (11, 11, NULL, 1, \(t + 510), \(t + 511), 6, 0, 0, 0),
                (12, 12, NULL, 6, \(t + 10), \(t + 11), 7, 1, 0, 0),
                (13, 13, NULL, 2, 0, 0, 7, 1, 0, 0),
                (14, 14, NULL, 7, \(t + 20), \(t + 21), 7, 1, 0, 0);
            INSERT INTO recipients (message, address, type, position) VALUES
                (1, 2, 0, 0), (1, 3, 0, 1), (2, 1, 0, 0), (3, 2, 0, 0), (5, 1, 0, 0), (5, 3, 1, 1);
            """)
        return url
    }

    // ── Gmail: label mailboxes ──

    static let uuidG = "CCCCCCCC-0000-4000-8000-00000000000C"
    static let gmailAllMail = "imap://\(uuidG)/%5BGmail%5D/All%20Mail"

    /// Mail's `labels` table, as Apple's Envelope Index has it: a message of
    /// a label mailbox (Gmail's INBOX and user labels) stays in the source
    /// mailbox (All Mail) and its membership of the label is a row here. The
    /// index on mailbox_id is an assumption, like the fixture's others.
    static let labelsSchema = """
        CREATE TABLE labels (message_id INTEGER NOT NULL, mailbox_id INTEGER NOT NULL,
            PRIMARY KEY (message_id, mailbox_id)) WITHOUT ROWID;
        CREATE INDEX labels_mailbox_id_index ON labels(mailbox_id);
        """

    /// Adds a Gmail account (`uuidG`, "Gmail" in `gmailAccounts`) to the small
    /// fixture: All Mail (20) holds its messages, INBOX (21), Work (22) and a
    /// nested label also called INBOX (24, `Lists/INBOX`) are label
    /// mailboxes whose `source` is All Mail, and Sent Mail (23) is empty.
    /// - 30: All Mail, t+600, unread, labelled INBOX
    /// - 31: All Mail, t+610, labelled INBOX, Work and Lists/INBOX
    /// - 32: All Mail, t+620, labelled Work
    /// - 33: All Mail, t+630, no label (archived)
    /// - 34: All Mail, t+640, deleted, labelled INBOX
    /// - 35: physically in INBOX, t+605
    static func addGmail(_ home: URL) {
        let db = openRW(dbURL(home))
        defer { sqlite3_close_v2(db) }
        let t = t0
        exec(db, labelsSchema)
        exec(db, """
            INSERT INTO mailboxes (ROWID, url, unread_count, source) VALUES
                (20, '\(gmailAllMail)', 1, NULL),
                (21, 'imap://\(uuidG)/INBOX', 1, 20),
                (22, 'imap://\(uuidG)/Work', 0, 20),
                (23, 'imap://\(uuidG)/%5BGmail%5D/Sent%20Mail', 0, NULL),
                (24, 'imap://\(uuidG)/Lists/INBOX', 0, 20);
            INSERT INTO messages (ROWID, subject, subject_prefix, sender, date_sent, date_received, mailbox, read, flagged, deleted) VALUES
                (30, 1, NULL, 1, \(t + 600), \(t + 601), 20, 0, 0, 0),
                (31, 6, NULL, 4, \(t + 610), \(t + 611), 20, 1, 1, 0),
                (32, 8, NULL, 3, \(t + 620), \(t + 621), 20, 1, 0, 0),
                (33, 9, NULL, 3, \(t + 630), \(t + 631), 20, 1, 0, 0),
                (34, 4, NULL, 1, \(t + 640), \(t + 641), 20, 0, 0, 1),
                (35, 5, NULL, 5, \(t + 605), \(t + 606), 21, 1, 0, 0);
            INSERT INTO labels (message_id, mailbox_id) VALUES
                (30, 21), (31, 21), (31, 22), (31, 24), (32, 22), (34, 21);
            INSERT INTO recipients (message, address, type, position) VALUES (30, 2, 0, 0);
            """)
    }

    /// The accounts of `makeAccounts` plus the Gmail one.
    static let gmailAccounts = [(uuidA, "Work", "work@example.com"), (uuidB, "Personal", "me@example.org"),
                                (uuidG, "Gmail", "me@gmail.example")]

    /// An empty database of the real layout (no rows), for fixtures that
    /// fill their own.
    @discardableResult
    static func makeSchema(_ home: URL) throws -> URL {
        try FileManager.default.createDirectory(at: Self.dataDir(home), withIntermediateDirectories: true)
        let url = Self.dbURL(home)
        let db = openRW(url)
        defer { sqlite3_close_v2(db) }
        Self.exec(db, "PRAGMA journal_mode=DELETE")
        Self.exec(db, Self.schema)
        return url
    }

    // ── .emlx files, in the layout `MailEmlxLocate` computes ──

    static let store = "C0FFEE00-1111-4222-8333-444455556666"

    static func vFolder(_ home: URL) -> URL {
        home.appendingPathComponent("Library/Mail/V10", isDirectory: true)
    }

    /// `<V10>/<account>/<a>.mbox/…/<store>/Data/<digits>/Messages` for a mailbox url.
    static func messagesFolder(_ home: URL, mailboxURL: String, rowid: Int64) throws -> URL {
        var dir = vFolder(home)
        for name in try MailEmlxLocate.mailboxFolders(url: mailboxURL) + [store, "Data"]
            + MailEmlxLocate.digitFolders(rowid: rowid) + ["Messages"] {
            dir.appendPathComponent(name, isDirectory: true)
        }
        return dir
    }

    static func emlxBytes(subject: String, from: String, body: String, messageID: String? = nil, date: String? = nil) -> Data {
        let message = (messageID.map { "Message-ID: \($0)\r\n" } ?? "") + (date.map { "Date: \($0)\r\n" } ?? "")
            + "Subject: \(subject)\r\nFrom: \(from)\r\nTo: x@example.com\r\n"
            + "Content-Type: text/plain; charset=utf-8\r\n\r\n\(body)\r\n"
        let plist = "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>\n"
        return Data("\(message.utf8.count)\n\(message)\(plist)".utf8)
    }

    /// Writes `<rowid>.emlx` (or `<rowid>.partial.emlx`) for the message,
    /// carrying the Message-ID the fixture stores for that number unless
    /// another (or none, "") is given.
    @discardableResult
    static func putEmlx(_ home: URL, mailboxURL: String, rowid: Int64, body: String, subject: String = "s",
                        from: String = "a@example.com", partial: Bool = false, messageID: String? = nil,
                        date: String? = nil) throws -> URL {
        let dir = try messagesFolder(home, mailboxURL: mailboxURL, rowid: rowid)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent(partial ? "\(rowid).partial.emlx" : "\(rowid).emlx")
        let id = messageID ?? Self.messageID(rowid)
        try emlxBytes(subject: subject, from: from, body: body, messageID: id.isEmpty ? nil : id, date: date).write(to: url)
        return url
    }

    @discardableResult
    static func makeAccounts(_ home: URL, rows: [(String, String, String)]? = nil, table: String = "ZACCOUNT") throws -> URL {
        let url = Self.accountsURL(home)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let db = openRW(url)
        defer { sqlite3_close_v2(db) }
        Self.exec(db, """
            CREATE TABLE \(table) (Z_PK INTEGER PRIMARY KEY, ZACCOUNTDESCRIPTION TEXT, ZUSERNAME TEXT, ZIDENTIFIER TEXT);
            """)
        let list = rows ?? [(Self.uuidA, "Work", "work@example.com"), (Self.uuidB, "Personal", "me@example.org")]
        for (id, name, email) in list {
            Self.exec(db, "INSERT INTO \(table) (ZACCOUNTDESCRIPTION, ZUSERNAME, ZIDENTIFIER) VALUES ('\(name)', '\(email)', '\(id)')")
        }
        return url
    }

    /// One ZACCOUNT row of `makeParentedAccounts`: nil is NULL. `type` is
    /// the account type's identifier (ZACCOUNTTYPE), which the reader never
    /// reads; it shows which real shape a fixture stands for.
    struct AccountRow {
        let pk: Int
        let parent: Int?
        let id: String
        let name: String?
        let email: String?
        var type: String? = nil
    }

    /// An Accounts database whose ZACCOUNT has the parent link the real one
    /// has (ZPARENTACCOUNT = the parent row's Z_PK) and its account type: a
    /// mail account is often an IMAP child of an Apple Account or a Google
    /// account whose row holds the description and username.
    @discardableResult
    static func makeParentedAccounts(_ home: URL, rows: [AccountRow]) throws -> URL {
        let url = Self.accountsURL(home)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let db = openRW(url)
        defer { sqlite3_close_v2(db) }
        Self.exec(db, """
            CREATE TABLE ZACCOUNTTYPE (Z_PK INTEGER PRIMARY KEY, ZIDENTIFIER TEXT);
            CREATE TABLE ZACCOUNT (Z_PK INTEGER PRIMARY KEY, ZACCOUNTTYPE INTEGER, ZPARENTACCOUNT INTEGER,
                ZACCOUNTDESCRIPTION TEXT, ZUSERNAME TEXT, ZIDENTIFIER TEXT);
            """)
        func sql(_ s: String?) -> String { s.map { "'\($0)'" } ?? "NULL" }
        var types: [String: Int] = [:]
        for r in rows {
            var type = "NULL"
            if let t = r.type {
                if types[t] == nil {
                    types[t] = types.count + 1
                    Self.exec(db, "INSERT INTO ZACCOUNTTYPE (Z_PK, ZIDENTIFIER) VALUES (\(types[t]!), '\(t)')")
                }
                type = String(types[t]!)
            }
            Self.exec(db, "INSERT INTO ZACCOUNT (Z_PK, ZACCOUNTTYPE, ZPARENTACCOUNT, ZACCOUNTDESCRIPTION, ZUSERNAME, ZIDENTIFIER) "
                + "VALUES (\(r.pk), \(type), \(r.parent.map(String.init) ?? "NULL"), \(sql(r.name)), \(sql(r.email)), '\(r.id)')")
        }
        return url
    }
}
