import XCTest
import SQLite3
@testable import BiteCrawlCore

/// int-p4r0ks: a message's `.emlx` found under Mail's folder from its row id
/// and read without a write or a followed link, over fixture folders in a
/// temporary HOME (never the real ~/Library/Mail).
final class MailEmlxLocateTests: XCTestCase {
    private var home: URL!

    private static let uuidA = MailDiskFixture.uuidA
    private static let store = "C0FFEE00-1111-4222-8333-444455556666"
    private static let rowid: Int64 = 49371
    private static let subject = "Fixture subject zebra"
    private static let address = "fixture.person@example.com"
    /// The subject the database gives row 49371.
    private static let rowSubject = "Quarterly Report"

    override func setUpWithError() throws {
        home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-emlxlocate-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        try MailDiskFixture.makeFixture(home)
        // 49371 in INBOX of account A, read and flagged; 7 is in [Gmail]/Sent Mail
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        defer { sqlite3_close_v2(db) }
        MailDiskFixture.exec(db, """
            INSERT INTO messages (ROWID, subject, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                VALUES (49371, 1, 1, \(MailDiskFixture.t0 + 900), \(MailDiskFixture.t0 + 901), 1, 1, 1, 0),
                       (49372, 1, 1, 0, 0, 99, 0, 0, 0);
            INSERT INTO mailboxes (ROWID, url, unread_count) VALUES
                (20, 'imap://\(Self.uuidA)/%2E%2E/%2E%2E/outside', 0),
                (21, 'imap://../INBOX', 0);
            INSERT INTO messages (ROWID, subject, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                VALUES (50001, 1, 1, 1, 1, 20, 0, 0, 0), (50002, 1, 1, 1, 1, 21, 0, 0, 0);
            """)
    }

    override func tearDownWithError() throws {
        if let paths = FileManager.default.enumerator(atPath: home.path) {
            for case let rel as String in paths {
                _ = try? FileManager.default.setAttributes([.posixPermissions: 0o700],
                                                           ofItemAtPath: home.appendingPathComponent(rel).path)
            }
        }
        try? FileManager.default.removeItem(at: home)
    }

    // ── helpers ──

    private var vFolder: URL { home.appendingPathComponent("Library/Mail/V10", isDirectory: true) }
    private var inbox: URL { vFolder.appendingPathComponent("\(Self.uuidA)/INBOX.mbox", isDirectory: true) }
    private var computedDir: URL {
        inbox.appendingPathComponent("\(Self.store)/Data/9/4/Messages", isDirectory: true)
    }
    private var realRoot: String { MailDisk.resolved(vFolder.path)! }

    /// A message file; by default it carries the Message-ID the fixture
    /// stores for 49371, so it proves to be that row's message. `messageID`
    /// "" leaves the header out; `date` adds a Date header.
    private static func emlxBytes(messageID: String? = nil, from: String = "Fixture Person <\(address)>",
                                  date: String? = nil, body: String = "hello body",
                                  subject: String = subject) -> Data {
        let id = messageID ?? MailDiskFixture.messageID(rowid)
        let message = (id.isEmpty ? "" : "Message-ID: \(id)\r\n") + (date.map { "Date: \($0)\r\n" } ?? "")
            + "Subject: \(subject)\r\nFrom: \(from)\r\nTo: x@example.com\r\n"
            + "Content-Type: text/plain\r\n\r\n\(body)\r\n"
        let plist = "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>\n"
        return Data("\(message.utf8.count)\n\(message)\(plist)".utf8)
    }

    /// Writes `name` in `dir`; with no data, a file carrying the Message-ID
    /// the fixture stores for the number the name starts with.
    @discardableResult
    private func put(_ dir: URL, _ name: String, _ data: Data? = nil) throws -> URL {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent(name)
        let number = MailEmlxLocate.leadingNumber(name) ?? Self.rowid
        try (data ?? Self.emlxBytes(messageID: MailDiskFixture.messageID(number))).write(to: url)
        return url
    }

    private func edit(_ sql: String) {
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        defer { sqlite3_close_v2(db) }
        MailDiskFixture.exec(db, sql)
    }

    private func found(_ url: String = "imap://\(uuidA)/INBOX") throws -> MailEmlxLocation {
        try MailEmlxLocate.locate(numbers: [Self.rowid], mailboxURL: url, root: realRoot).get().files[0]
    }

    private func reader() -> MailDiskReader {
        MailDiskReader(source: MailDiskReadSource(home: home.path, mailRunning: { false }))
    }

    private func failure(_ rowid: Int64, layout: MailEmlxLayout = .standard,
                         file: StaticString = #filePath, line: UInt = #line) -> MailEmlxReadError? {
        do {
            _ = try reader().emlx(rowid: rowid, layout: layout)
            XCTFail("expected a failure", file: file, line: line)
            return nil
        } catch {
            XCTAssertTrue(error is MailEmlxReadError, "\(error)", file: file, line: line)
            return error as? MailEmlxReadError
        }
    }

    private func budget(ms: Int = 5000) -> MailDiskBudget {
        MailDiskBudget(ms: ms, clock: { DispatchTime.now().uptimeNanoseconds })
    }

    private func tree(_ url: URL) -> [String: Data] {
        var out: [String: Data] = [:]
        guard let paths = FileManager.default.enumerator(atPath: url.path) else { return out }
        for case let rel as String in paths {
            out[rel] = (try? Data(contentsOf: url.appendingPathComponent(rel))) ?? Data()
        }
        return out
    }

    private func mtime(_ url: URL) throws -> Date {
        try FileManager.default.attributesOfItem(atPath: url.path)[.modificationDate] as! Date
    }

    // ── the layout ──

    func testDigitFoldersComeFromTheRowIDLeastSignificantFirst() {
        XCTAssertEqual(MailEmlxLocate.digitFolders(rowid: 49371), ["9", "4"])
        XCTAssertEqual(MailEmlxLocate.digitFolders(rowid: 999), [])
        XCTAssertEqual(MailEmlxLocate.digitFolders(rowid: 1000), ["1"])
        XCTAssertEqual(MailEmlxLocate.digitFolders(rowid: 1_234_567), ["4", "3", "2", "1"])
    }

    func testMailboxURLsBecomeDecodedMboxFolders() throws {
        XCTAssertEqual(try MailEmlxLocate.mailboxFolders(url: "imap://\(Self.uuidA)/INBOX"), [Self.uuidA, "INBOX.mbox"])
        XCTAssertEqual(try MailEmlxLocate.mailboxFolders(url: "imap://\(Self.uuidA)/%5BGmail%5D/Sent%20Mail"),
                       [Self.uuidA, "[Gmail].mbox", "Sent Mail.mbox"])
    }

    // int-p4r0ks#ac4
    func testHostileMailboxURLComponentsAreRefused() {
        let urls = [
            "imap://\(Self.uuidA)/%2E%2E", "imap://\(Self.uuidA)/..", "imap://\(Self.uuidA)/.",
            "imap://\(Self.uuidA)/a%2Fb", "imap://\(Self.uuidA)/a%00b", "imap://\(Self.uuidA)//INBOX",
            "imap://\(Self.uuidA)/INBOX/", "imap://\(Self.uuidA)/%ZZ", "imap://../INBOX", "imap://%2E%2E/INBOX",
            "imap:///INBOX", "imap://\(Self.uuidA)", "no-scheme/INBOX",
        ]
        for url in urls {
            XCTAssertThrowsError(try MailEmlxLocate.mailboxFolders(url: url), url) { error in
                XCTAssertEqual(error as? MailEmlxReadError, .malformed, url)
            }
        }
    }

    // ── found and read ──

    // int-p4r0ks#ac2 int-p4r0ks#ac4
    func testReadsTheFileAtTheComputedPathAndChangesNothing() throws {
        let file = try put(computedDir, "49371.emlx")
        let before = tree(vFolder)
        let mtimeBefore = try mtime(file)

        let got = try reader().emlx(rowid: Self.rowid)
        XCTAssertEqual(got.data, Self.emlxBytes())
        XCTAssertEqual(got.via, .computed)
        XCTAssertEqual(got.mailbox, "INBOX")
        XCTAssertTrue(got.read)
        XCTAssertTrue(got.flagged)
        XCTAssertEqual(got.dateReceived, Date(timeIntervalSince1970: TimeInterval(MailDiskFixture.t0 + 901)))
        XCTAssertEqual(try MailEmlx.parse(got.data).subject, Self.subject)

        // never a write: the same files, the same bytes, the same mtime, nothing beside
        XCTAssertEqual(tree(vFolder), before)
        XCTAssertEqual(try mtime(file), mtimeBefore)
    }

    func testANestedMailboxIsFoundUnderItsParent() throws {
        let dir = vFolder.appendingPathComponent("\(Self.uuidA)/[Gmail].mbox/Sent Mail.mbox/\(Self.store)/Data/Messages")
        try put(dir, "5.emlx")
        let got = try reader().emlx(rowid: 5)
        XCTAssertEqual(got.via, .computed)
        XCTAssertEqual(got.mailbox, "Sent Mail")
    }

    // int-p4r0ks#ac2
    func testAFileOffTheComputedPathIsNotTaken() throws {
        try put(inbox.appendingPathComponent("\(Self.store)/Data/1/2/3/Messages"), "49371.emlx")
        XCTAssertEqual(failure(Self.rowid), .missing)
    }

    // ── ac2: partial and missing ──

    // asm-r7d5kp: a partial file is read and handed on as partial; a full file beside it wins
    func testOnlyAPartialFileIsReadAsPartial() throws {
        try put(computedDir, "49371.partial.emlx")
        let got = try reader().emlx(rowid: Self.rowid)
        XCTAssertTrue(got.partial)
        XCTAssertEqual(got.data, Self.emlxBytes())
        XCTAssertEqual(try MailEmlxLocate.message(got.data, partial: got.partial).body, "hello body")
        try put(computedDir, "49371.emlx")
        XCTAssertFalse(try reader().emlx(rowid: Self.rowid).partial)
    }

    // int-p4r0ks#ac2: a partial file that does not hold the text is still `partial`
    func testAPartialFileWithoutItsTextIsPartial() throws {
        let message = "Message-ID: \(MailDiskFixture.messageID(Self.rowid))\r\nSubject: s\r\nFrom: a@example.com\r\n"
            + "Content-Type: text/plain\r\nX-Apple-Content-Length: 80\r\n\r\n"
        try put(computedDir, "49371.partial.emlx", Data("\(message.utf8.count)\n\(message)".utf8))
        let got = try reader().emlx(rowid: Self.rowid)
        XCTAssertThrowsError(try MailEmlxLocate.message(got.data, partial: got.partial)) {
            XCTAssertEqual($0 as? MailEmlxReadError, .partial)
        }
    }

    // int-p4r0ks#ac2
    func testMissingFilesFoldersAndRowsAreMissing() throws {
        // no mailbox folder at all
        XCTAssertEqual(failure(Self.rowid), .missing)
        // the mailbox folder but no file in it (not downloaded)
        try FileManager.default.createDirectory(at: computedDir, withIntermediateDirectories: true)
        XCTAssertEqual(failure(Self.rowid), .missing)
        // no such row; a row whose mailbox row is gone
        XCTAssertEqual(failure(987_654), .missing)
        XCTAssertEqual(failure(49372), .missing)
        XCTAssertEqual(failure(0), .missing)
    }

    // int-p4r0ks#ac2
    func testNoMailFolderIsTheReadersToken() throws {
        try FileManager.default.removeItem(at: home.appendingPathComponent("Library/Mail"))
        XCTAssertEqual(failure(Self.rowid), .notFound)
    }

    // ── ac4: never out of Mail's folder ──

    // int-p4r0ks#ac4
    func testDotDotFromACraftedMailboxURLIsRefused() throws {
        // what `../../outside` would reach from V10/<uuid>
        try put(home.appendingPathComponent("Library/outside.mbox/\(Self.store)/Data/50/Messages"), "50001.emlx")
        try put(home.appendingPathComponent("Library/Mail/outside.mbox/\(Self.store)/Data/Messages"), "50001.emlx")
        XCTAssertEqual(failure(50001), .malformed)
        XCTAssertEqual(failure(50002), .malformed)
        // a layout that hands back a dot-dot or an absolute name is refused by the walk itself
        for bad in [["..", "..", "outside"], ["/etc"], [Self.uuidA, "a\u{0}b"], [""]] {
            let layout = MailEmlxLayout(mailboxFolders: { _ in bad }, messageFolders: { _ in ["Messages"] },
                                        fileNames: { ("\($0).emlx", "\($0).partial.emlx") })
            XCTAssertEqual(failure(Self.rowid, layout: layout), .malformed, "\(bad)")
        }
        let badFile = MailEmlxLayout(mailboxFolders: { _ in [Self.uuidA, "INBOX.mbox"] },
                                     messageFolders: { _ in ["Messages"] }, fileNames: { _ in ("../x.emlx", "y") })
        XCTAssertEqual(failure(Self.rowid, layout: badFile), .malformed)
    }

    // int-p4r0ks#ac4
    func testASymlinkedMailboxFolderPointingOutsideIsRefused() throws {
        let outside = home.appendingPathComponent("outside/INBOX.mbox")
        try put(outside.appendingPathComponent("\(Self.store)/Data/9/4/Messages"), "49371.emlx")
        try FileManager.default.createDirectory(at: inbox.deletingLastPathComponent(), withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: inbox, withDestinationURL: outside)
        XCTAssertEqual(failure(Self.rowid), .malformed)
    }

    // int-p4r0ks#ac4
    func testSymlinkedDataOrMessagesFoldersAreRefused() throws {
        let outside = home.appendingPathComponent("outside/Messages")
        try put(outside, "49371.emlx")
        let parent = computedDir.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: computedDir, withDestinationURL: outside)
        XCTAssertEqual(failure(Self.rowid), .malformed)
    }

    // int-p4r0ks#ac4
    func testASymlinkedEmlxIsRefusedWhereverItPoints() throws {
        let outsideFile = try put(home.appendingPathComponent("outside"), "secret.emlx")
        try FileManager.default.createDirectory(at: computedDir, withIntermediateDirectories: true)
        let link = computedDir.appendingPathComponent("49371.emlx")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: outsideFile)
        XCTAssertEqual(failure(Self.rowid), .malformed)
        // a link whose target is inside Mail's folder is refused all the same
        try FileManager.default.removeItem(at: link)
        let inside = try put(computedDir, "other.emlx")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: inside)
        XCTAssertEqual(failure(Self.rowid), .malformed)
    }

    // int-p4r0ks#ac4
    func testSymlinkLoopsAreRefusedAndTheSearchEnds() throws {
        try FileManager.default.createDirectory(at: computedDir, withIntermediateDirectories: true)
        let fm = FileManager.default
        try fm.createSymbolicLink(atPath: computedDir.appendingPathComponent("49371.emlx").path, withDestinationPath: "loop")
        try fm.createSymbolicLink(atPath: computedDir.appendingPathComponent("loop").path, withDestinationPath: "49371.emlx")
        XCTAssertEqual(failure(Self.rowid), .malformed)

        // a folder loop off the computed path is never met
        try fm.removeItem(at: inbox)
        let data = inbox.appendingPathComponent("\(Self.store)/Data")
        try fm.createDirectory(at: data, withIntermediateDirectories: true)
        try fm.createSymbolicLink(atPath: data.appendingPathComponent("again").path, withDestinationPath: ".")
        try fm.createSymbolicLink(atPath: data.appendingPathComponent("up").path, withDestinationPath: "..")
        XCTAssertEqual(failure(Self.rowid), .missing)
    }

    // int-p4r0ks#ac4
    func testAFIFOOrAFolderNamedLikeTheFileIsRefused() throws {
        try FileManager.default.createDirectory(at: computedDir, withIntermediateDirectories: true)
        let path = computedDir.appendingPathComponent("49371.emlx").path
        XCTAssertEqual(mkfifo(path, 0o600), 0)
        let started = Date()
        XCTAssertEqual(failure(Self.rowid), .malformed)
        XCTAssertLessThan(Date().timeIntervalSince(started), 2, "a FIFO is never opened")
        try FileManager.default.removeItem(atPath: path)
        try FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: false)
        XCTAssertEqual(failure(Self.rowid), .malformed)
    }

    // int-p4r0ks#ac4
    func testAFileLargerThanTheBoundIsNeverRead() throws {
        let file = try put(computedDir, "49371.emlx", Data())
        let handle = try FileHandle(forWritingTo: file)
        try handle.truncate(atOffset: UInt64(MailEmlxLocate.maxFileBytes + 1))
        try handle.close()
        XCTAssertEqual(MailEmlxLocate.maxFileBytes, MailEmlx.maxMessageBytes + MailEmlxLocate.slackBytes)
        XCTAssertEqual(failure(Self.rowid), .tooLarge)
    }

    // int-p4r0ks#ac4
    func testAFileThatChangesWhileItIsReadIsRefused() throws {
        let file = try put(computedDir, "49371.emlx")
        // shrinks between the stat and the read
        var loc = try found()
        XCTAssertEqual(MailEmlxLocate.read(loc, root: realRoot, afterOpen: { truncate(file.path, 10) }).failureToken,
                       "malformed")
        // the same size, rewritten (a new mtime) while read
        try put(computedDir, "49371.emlx")
        loc = try found()
        let changed = MailEmlxLocate.read(loc, root: realRoot, afterOpen: {
            var times = [timeval(tv_sec: 1_000_000, tv_usec: 0), timeval(tv_sec: 1_000_000, tv_usec: 0)]
            _ = utimes(file.path, &times)
        })
        XCTAssertEqual(changed.failureToken, "malformed")
        // replaced by another file after it was found
        loc = try found()
        try FileManager.default.removeItem(at: file)
        try put(computedDir, "49371.emlx")
        XCTAssertEqual(MailEmlxLocate.read(loc, root: realRoot).failureToken, "malformed")
        // a smaller bound than the file
        loc = try found()
        XCTAssertEqual(MailEmlxLocate.read(loc, root: realRoot, maxBytes: 10).failureToken, "too_large")
    }

    // int-p4r0ks#ac4
    func testAParentSwappedForALinkBeforeTheOpenIsRefused() throws {
        let file = try put(computedDir, "49371.emlx")
        // the same inode outside Mail's folder, so only where it was opened differs
        let outside = home.appendingPathComponent("outside/Messages", isDirectory: true)
        try FileManager.default.createDirectory(at: outside, withIntermediateDirectories: true)
        XCTAssertEqual(link(file.path, outside.appendingPathComponent("49371.emlx").path), 0)
        let loc = try found()
        let messages = computedDir.path
        let result = MailEmlxLocate.read(loc, root: realRoot, beforeOpen: {
            XCTAssertEqual(rename(messages, messages + ".real"), 0)
            XCTAssertEqual(symlink(outside.path, messages), 0)
        })
        XCTAssertEqual(result.failureToken, "malformed")
    }

    // int-p4r0ks#ac4
    func testASymlinkedStoreFolderIsMalformedNotMissing() throws {
        let outside = home.appendingPathComponent("outside/\(Self.store)", isDirectory: true)
        try put(outside.appendingPathComponent("Data/9/4/Messages"), "49371.emlx")
        try FileManager.default.createDirectory(at: inbox, withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: inbox.appendingPathComponent(Self.store),
                                                   withDestinationURL: outside)
        XCTAssertEqual(failure(Self.rowid), .malformed)
        // nothing there at all is missing
        try FileManager.default.removeItem(at: inbox.appendingPathComponent(Self.store))
        XCTAssertEqual(failure(Self.rowid), .missing)
    }

    // int-p4r0ks#ac2
    func testAStoreFolderIsFoundBehindManyOtherEntries() throws {
        try put(computedDir, "49371.emlx")
        for i in 0..<10_500 {
            let fd = open(inbox.appendingPathComponent("other-\(i)").path, O_WRONLY | O_CREAT | O_EXCL, 0o600)
            XCTAssertGreaterThanOrEqual(fd, 0)
            close(fd)
        }
        XCTAssertEqual(try reader().emlx(rowid: Self.rowid).via, .computed)
    }

    // int-p4r0ks#ac2
    func testARefusedFolderOrFileIsUnreadable() throws {
        let file = try put(computedDir, "49371.emlx")
        XCTAssertEqual(chmod(file.path, 0), 0)
        XCTAssertEqual(failure(Self.rowid), .unreadable)
        XCTAssertEqual(chmod(file.path, 0o600), 0)
        XCTAssertEqual(chmod(computedDir.path, 0), 0)
        XCTAssertEqual(failure(Self.rowid), .unreadable)
    }

    // int-p4r0ks#ac2
    func testTokensAreStableAndCoverTheParserAndTheReader() {
        XCTAssertEqual(MailEmlxReadError.partial.token, "partial")
        XCTAssertEqual(MailEmlxReadError.missing.token, "missing")
        XCTAssertEqual(MailEmlxReadError.unreadable.token, "unreadable")
        XCTAssertEqual(MailEmlxReadError.malformed.token, "malformed")
        XCTAssertEqual(MailEmlxReadError.tooLarge.token, "too_large")
        for e in MailDiskReadError.allCases { XCTAssertEqual(MailEmlxReadError(e).token, e.token) }
        for e in MailEmlxError.allCases { XCTAssertEqual(MailEmlxReadError(e).token, e.token) }
    }

    // ── the probe ──

    func testTheProbeReportsShapesNeverNamesOrValues() throws {
        try put(computedDir, "49371.emlx")
        let intl = vFolder.appendingPathComponent("\(Self.uuidA)/Intl.mbox/\(Self.store)")
        try put(intl.appendingPathComponent("Data/Messages"), "14.partial.emlx")
        try put(intl.appendingPathComponent("deep/er/Messages"), "13.emlx")
        let report = reader().emlxProbe(count: 6)
        XCTAssertEqual(report.state, "ready")
        let text = report.json()
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
        XCTAssertEqual(Set(obj.keys), ["state", "count", "elapsed_ms", "stopped", "messages"])
        let messages = try XCTUnwrap(obj["messages"] as? [[String: Any]])
        XCTAssertEqual(messages.count, 6)
        for m in messages { XCTAssertEqual(Set(m.keys), ["found", "kind", "shape", "via", "size", "reason"]) }
        // newest by row id first: 50002, 50001 (refused urls), 49372 (no mailbox), 49371, 14, 13
        XCTAssertEqual(messages.map { $0["kind"] as? String }, ["missing", "missing", "missing", "emlx", "partial", "missing"])
        // a partial file has no reason: it is served when it holds the text, and the probe reads no bytes
        XCTAssertEqual(messages.map { $0["reason"] as? String }, ["malformed", "malformed", "missing", nil, nil, "missing"])
        XCTAssertEqual(messages[3]["shape"] as? String, "uuid/mbox/guid/Data/digit/digit/Messages/ROWID.emlx")
        XCTAssertEqual(messages[3]["via"] as? String, "computed")
        XCTAssertEqual(messages[3]["size"] as? String, "<1KB")
        XCTAssertEqual(messages[4]["shape"] as? String, "uuid/mbox/guid/Data/Messages/ROWID.partial.emlx")
        XCTAssertEqual(messages[0]["found"] as? Bool, false)

        for leak in [home.path, realRoot, Self.uuidA, Self.store, "INBOX", "Intl", "49371", "50001", Self.subject,
                     Self.address, "alice@example.com", "Quarterly", "example"] {
            XCTAssertFalse(text.contains(leak), "the probe printed \(leak)")
        }
    }

    // ── which file is the message's (asm-w472g6) ──

    private var uidDir: URL { inbox.appendingPathComponent("\(Self.store)/Data/1/Messages", isDirectory: true) }
    /// 49371's date_sent (t0 + 900) as a Date header, and `shift` seconds off it.
    private static func sentHeader(shift: Int64 = 0) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(secondsFromGMT: 0)
        f.dateFormat = "EEE, d MMM yyyy HH:mm:ss Z"
        return f.string(from: Date(timeIntervalSince1970: TimeInterval(MailDiskFixture.t0 + 900 + shift)))
    }
    private func body(_ rowid: Int64 = rowid) throws -> String {
        let got = try reader().emlx(rowid: rowid)
        return try MailEmlxLocate.message(got.data, partial: got.partial).body
    }

    func testTheCandidateNumbersAreTheUidThenTheRowId() {
        XCTAssertEqual(MailEmlxLocate.fileNumbers(rowid: 7, remoteID: 1446), [1446, 7])
        XCTAssertEqual(MailEmlxLocate.fileNumbers(rowid: 7, remoteID: 7), [7])
        XCTAssertEqual(MailEmlxLocate.fileNumbers(rowid: 7, remoteID: 0), [7])
        XCTAssertEqual(MailEmlxLocate.fileNumbers(rowid: 7, remoteID: -2), [7])
        XCTAssertEqual(MailEmlxLocate.fileNumbers(rowid: 0, remoteID: 0), [])
    }

    // a Message-ID is the sender's to write: copied onto another message it
    // is refused when the date and the sender both say otherwise
    func testACopiedMessageIdWithAnotherDateAndSenderIsRefused() {
        let t: Int64 = 1_700_000_000
        let row = MailEmlxIdentity(rowid: 1, remoteID: 0, dateSent: t, sender: "alice@example.com", messageID: "<id@host>")
        let later = Date(timeIntervalSince1970: TimeInterval(t + 60))
        XCTAssertFalse(row.matches(.init(messageID: "<id@host>", date: later, fromAddress: "mallory@example.com")))
        XCTAssertTrue(row.matches(.init(messageID: "<id@host>", date: later, fromAddress: "alice@example.com")))
        // a comment after the id is not part of it
        XCTAssertTrue(row.matches(.init(messageID: "<id@host> (added by mx)", date: nil, fromAddress: nil)))
    }

    // the zone written with a colon, or with GMT before it, still dates a message
    func testAZoneWrittenWithAColonOrGMTIsRead() {
        for zone in ["+01:00", "GMT+0100", "UTC+01:00", "+0100"] {
            XCTAssertEqual(MailEmlx.parseDate("Tue, 1 Oct 2024 10:00:00 \(zone)")?.timeIntervalSince1970,
                           1_727_773_200, zone)
        }
    }

    func testAMessageIsMatchedByItsMessageIdElseByDateAndSender() {
        let t: Int64 = 1_700_000_000
        let at = Date(timeIntervalSince1970: TimeInterval(t))
        let row = MailEmlxIdentity(rowid: 1, remoteID: 0, dateSent: t, sender: "Alice@Example.com", messageID: " <ID-1@Host> ")
        // the Message-IDs decide when both are there: brackets, blanks and case aside
        XCTAssertTrue(row.matches(.init(messageID: "id-1@host", date: nil, fromAddress: nil)))
        XCTAssertFalse(row.matches(.init(messageID: "<id-2@host>", date: at, fromAddress: "alice@example.com")))
        // the file has none: date within a second and the same sender
        XCTAssertTrue(row.matches(.init(messageID: nil, date: at.addingTimeInterval(1), fromAddress: "ALICE@example.com")))
        XCTAssertTrue(row.matches(.init(messageID: "  <>  ", date: at.addingTimeInterval(-1), fromAddress: "alice@example.com")))
        XCTAssertFalse(row.matches(.init(messageID: nil, date: at.addingTimeInterval(2), fromAddress: "alice@example.com")))
        XCTAssertFalse(row.matches(.init(messageID: nil, date: at, fromAddress: "bob@example.com")))
        XCTAssertFalse(row.matches(.init(messageID: nil, date: nil, fromAddress: "alice@example.com")))
        XCTAssertFalse(row.matches(.init(messageID: nil, date: at, fromAddress: nil)))
        // the row has no stored id, or no date or sender
        let bare = MailEmlxIdentity(rowid: 1, remoteID: 0, dateSent: t, sender: "alice@example.com", messageID: nil)
        XCTAssertTrue(bare.matches(.init(messageID: "<any@host>", date: at, fromAddress: "alice@example.com")))
        for row in [MailEmlxIdentity(rowid: 1, remoteID: 0, dateSent: 0, sender: "alice@example.com", messageID: nil),
                    MailEmlxIdentity(rowid: 1, remoteID: 0, dateSent: t, sender: nil, messageID: nil),
                    MailEmlxIdentity(rowid: 1, remoteID: 0, dateSent: t, sender: "", messageID: ""),
                    MailEmlxIdentity(rowid: 1, remoteID: 0, dateSent: nil, sender: "alice@example.com", messageID: "<x@y>")] {
            XCTAssertFalse(row.matches(.init(messageID: nil, date: at, fromAddress: "alice@example.com")), "\(row)")
        }
    }

    func testTheHeadersAreReadFromTheTopSectionOnlyWithinTheParserBounds() throws {
        let got = try MailEmlx.identity(Self.emlxBytes(date: Self.sentHeader()))
        XCTAssertEqual(got.messageID, MailDiskFixture.messageID(Self.rowid))
        XCTAssertEqual(got.fromAddress, Self.address)
        XCTAssertEqual(got.date, Date(timeIntervalSince1970: TimeInterval(MailDiskFixture.t0 + 900)))
        // a huge header section is refused as the parser refuses it
        let huge = "Message-ID: <a@b>\r\nX-Big: " + String(repeating: "x", count: MailEmlx.maxHeaderBytes) + "\r\n\r\nbody"
        XCTAssertThrowsError(try MailEmlx.identity(Data("\(huge.utf8.count)\n\(huge)".utf8))) {
            XCTAssertEqual($0 as? MailEmlxError, .tooLarge)
        }
        XCTAssertThrowsError(try MailEmlx.identity(Data("99999\nSubject: x\n\nbody".utf8))) {
            XCTAssertEqual($0 as? MailEmlxError, .truncated)
        }
    }

    // a ROWID-named file is the message's when its headers say so, uid or not
    func testAFileNamedByTheRowIdIsServed() throws {
        edit("UPDATE messages SET remote_id = 1446 WHERE ROWID = \(Self.rowid)")
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes())
        XCTAssertEqual(try body(), "hello body")
    }

    func testAFileNamedByTheUidIsServed() throws {
        edit("UPDATE messages SET remote_id = 1446 WHERE ROWID = \(Self.rowid)")
        try put(uidDir, "1446.emlx", Self.emlxBytes(body: "by the uid"))
        XCTAssertEqual(try body(), "by the uid")
        let report = reader().emlxProbe(count: 20)
        let found = try XCTUnwrap(report.messages.first { $0.found })
        XCTAssertEqual(found.shape, "uuid/mbox/guid/Data/digit/Messages/ROWID.emlx")
        XCTAssertEqual(found.via, "computed")
    }

    // the uid path holds another message's file: never served
    func testAnotherMessagesFileAtTheUidPathIsNeverServed() throws {
        edit("UPDATE messages SET remote_id = 1446 WHERE ROWID = \(Self.rowid)")
        try put(uidDir, "1446.emlx", Self.emlxBytes(messageID: "<someone-else@bite.test>", date: Self.sentHeader()))
        XCTAssertEqual(failure(Self.rowid), .missing)
        // the probe still says a candidate is there: it reads no bytes
        XCTAssertTrue(reader().emlxProbe(count: 20).messages.contains { $0.found })

        // no stored Message-ID: a different date, or a different sender, is another message
        edit("UPDATE message_global_data SET message_id_header = NULL")
        try put(uidDir, "1446.emlx", Self.emlxBytes(messageID: "", from: "alice@example.com", date: Self.sentHeader(shift: 5)))
        XCTAssertEqual(failure(Self.rowid), .missing)
        try put(uidDir, "1446.emlx", Self.emlxBytes(messageID: "", from: "bob@example.com", date: Self.sentHeader()))
        XCTAssertEqual(failure(Self.rowid), .missing)
        // the same date (within a second) and sender is the message
        // the same date and sender with another subject is another message
        try put(uidDir, "1446.emlx", Self.emlxBytes(messageID: "", from: "alice@example.com", date: Self.sentHeader()))
        XCTAssertEqual(failure(Self.rowid), .missing)
        try put(uidDir, "1446.emlx", Self.emlxBytes(messageID: "", from: "A <ALICE@example.com>", date: Self.sentHeader(shift: 1),
                                                    subject: Self.rowSubject))
        XCTAssertEqual(try body(), "hello body")
    }

    func testWithBothNamesPresentOnlyTheMatchingOneIsServed() throws {
        edit("UPDATE messages SET remote_id = 1446 WHERE ROWID = \(Self.rowid)")
        // the uid is tried first and is another message's; the row id's is this one
        try put(uidDir, "1446.emlx", Self.emlxBytes(messageID: "<other@bite.test>", body: "not this one"))
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(body: "this one"))
        XCTAssertEqual(try body(), "this one")
        // and the other way round
        try put(uidDir, "1446.emlx", Self.emlxBytes(body: "the uid's"))
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<other@bite.test>"))
        XCTAssertEqual(try body(), "the uid's")
    }

    func testAMatchingFullFileIsPreferredToAMatchingPartialOne() throws {
        edit("UPDATE messages SET remote_id = 1446 WHERE ROWID = \(Self.rowid)")
        try put(uidDir, "1446.partial.emlx", Self.emlxBytes(body: "partial text"))
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(body: "full text"))
        let got = try reader().emlx(rowid: Self.rowid)
        XCTAssertFalse(got.partial)
        XCTAssertEqual(try body(), "full text")
        // a full file that is another message's does not beat the matching partial
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<other@bite.test>"))
        XCTAssertTrue(try reader().emlx(rowid: Self.rowid).partial)
        XCTAssertEqual(try body(), "partial text")
    }

    func testWithoutTheGlobalDataTableDateAndSenderStillMatch() throws {
        edit("DROP TABLE message_global_data")
        // the file's Message-ID has nothing to be compared with
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<whatever@bite.test>",
                                                                  from: "alice@example.com", date: Self.sentHeader(),
                                                                  subject: Self.rowSubject))
        XCTAssertEqual(try body(), "hello body")
        // the crawl's bodies read it the same way
        let bodies = MailDiskCrawl.fileBodies(source: MailDiskReadSource(home: home.path, mailRunning: { false }))
        func crawl(_ row: MailEmlxIdentity) -> Result<String, MailEmlxReadError> {
            bodies(Self.rowid, row, "imap://\(Self.uuidA)/INBOX")
        }
        let row = MailEmlxIdentity(rowid: Self.rowid, remoteID: 0, dateSent: MailDiskFixture.t0 + 900,
                                   sender: "alice@example.com", messageID: nil, subject: Self.rowSubject)
        XCTAssertEqual(try crawl(row).get(), "hello body")
        let elsewhere = MailEmlxIdentity(rowid: Self.rowid, remoteID: 0, dateSent: MailDiskFixture.t0 + 900,
                                         sender: "bob@example.com", messageID: nil, subject: Self.rowSubject)
        XCTAssertEqual(crawl(elsewhere).failureToken, "missing")
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(from: "alice@example.com", date: Self.sentHeader(shift: -3)))
        XCTAssertEqual(failure(Self.rowid), .missing)
    }

    func testNoSenderOrDateAndNoMessageIdMatchIsMissing() throws {
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "", from: "alice@example.com", date: Self.sentHeader(),
                                                                  subject: Self.rowSubject))
        // the file has no Message-ID, so date, sender and subject decide: here they match
        XCTAssertEqual(try body(), "hello body")
        edit("UPDATE messages SET sender = NULL WHERE ROWID = \(Self.rowid)")
        XCTAssertEqual(failure(Self.rowid), .missing)
        edit("UPDATE messages SET sender = 1, date_sent = 0 WHERE ROWID = \(Self.rowid)")
        XCTAssertEqual(failure(Self.rowid), .missing)
        // a sender whose address row is gone is no sender
        edit("UPDATE messages SET sender = 999, date_sent = \(MailDiskFixture.t0 + 900) WHERE ROWID = \(Self.rowid)")
        XCTAssertEqual(failure(Self.rowid), .missing)
    }

    // an IMAP row with no uid tries its row id, which identity protects
    func testAnImapMessageWithNoUidTriesItsRowId() throws {
        edit("UPDATE messages SET remote_id = 0 WHERE ROWID = \(Self.rowid)")
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<another-uid@bite.test>"))
        XCTAssertEqual(failure(Self.rowid), .missing)
        try put(computedDir, "\(Self.rowid).emlx")
        XCTAssertEqual(try body(), "hello body")
    }

    // a candidate that could not be checked keeps its token only when nothing matched
    func testAnUncheckableCandidateKeepsItsTokenOnlyWhenNothingMatched() throws {
        edit("UPDATE messages SET remote_id = 1446 WHERE ROWID = \(Self.rowid)")
        let refused = try put(uidDir, "1446.emlx")
        XCTAssertEqual(chmod(refused.path, 0), 0)
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<other@bite.test>"))
        XCTAssertEqual(failure(Self.rowid), .unreadable)
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(body: "readable and matching"))
        XCTAssertEqual(try body(), "readable and matching")
        // a link at one candidate path is not followed, and does not stop the other
        XCTAssertEqual(chmod(refused.path, 0o600), 0)
        try FileManager.default.removeItem(at: refused)
        try FileManager.default.createSymbolicLink(at: refused, withDestinationURL: computedDir.appendingPathComponent("\(Self.rowid).emlx"))
        XCTAssertEqual(try body(), "readable and matching")
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<other@bite.test>"))
        XCTAssertEqual(failure(Self.rowid), .malformed)
    }

    // an attachment may be named like any message's file
    func testAnAttachmentNamedLikeAMessageFileIsNotTheMessage() throws {
        let data = inbox.appendingPathComponent("\(Self.store)/Data/9/4")
        try put(data.appendingPathComponent("Attachments/12/2"), "\(Self.rowid).emlx")
        try put(data.appendingPathComponent("elsewhere"), "\(Self.rowid).emlx")
        XCTAssertThrowsError(try reader().emlx(rowid: Self.rowid)) {
            XCTAssertEqual($0 as? MailEmlxReadError, .missing)
        }
    }

    // copies in two store folders that both prove to be the message are the same message
    func testTheSameNameInTwoStoreFoldersIsServedOnlyWhenItMatches() throws {
        let other = inbox.appendingPathComponent("D0FFEE00-1111-4222-8333-444455556666/Data/9/4/Messages")
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<stale@bite.test>", body: "stale"))
        try put(other, "\(Self.rowid).emlx", Self.emlxBytes(body: "current"))
        XCTAssertEqual(try body(), "current")
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(body: "current"))
        XCTAssertEqual(try body(), "current")
        try put(computedDir, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<stale@bite.test>"))
        try put(other, "\(Self.rowid).emlx", Self.emlxBytes(messageID: "<stale2@bite.test>"))
        XCTAssertEqual(failure(Self.rowid), .missing)
    }

    func testTheCensusSaysShapesAndRowIdsNeverNames() throws {
        try put(computedDir, "49371.emlx")
        let intl = vFolder.appendingPathComponent("\(Self.uuidA)/Intl.mbox/\(Self.store)")
        try put(intl.appendingPathComponent("deep/er/Messages"), "13.emlx")
        try put(intl.appendingPathComponent("deep/er/Messages"), "13.emlxpart")
        let report = reader().emlxCensus(count: 20)
        XCTAssertEqual(report.state, "ready")
        let text = report.json()
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
        XCTAssertEqual(Set(obj.keys), ["state", "messages", "shapes", "file_number_min", "file_number_max",
                                       "sample_row_ids", "folders", "stopped", "elapsed_ms"])
        let messages = try XCTUnwrap(obj["messages"] as? [[String: String]])
        let found = try XCTUnwrap(messages.first { $0["row_id"] == "49371" })
        // the row id, and the uid and global_message_id the fixture gives it, all 49371
        XCTAssertEqual(found["files_named_by_an_id"], "3")
        XCTAssertTrue(try XCTUnwrap(found["file_shapes"]).hasPrefix("rowid uuid/mbox/guid/Data/digit/digit/Messages/ROWID.emlx"))
        XCTAssertTrue(try XCTUnwrap(found["file_shapes"]).hasSuffix("digit_folders_match_number=true"))
        XCTAssertEqual(found["mailbox_components_found"], found["mailbox_components"])
        let deep = try XCTUnwrap(messages.first { $0["row_id"] == "13" })
        XCTAssertTrue(try XCTUnwrap(deep["file_shapes"]).hasPrefix("rowid uuid/mbox/guid/name/name/Messages/ROWID.emlx digit_folders_match_number=false"))
        let shapes = try XCTUnwrap(obj["shapes"] as? [String: [String: Int]])
        XCTAssertEqual(shapes["uuid/mbox/guid/name/name/Messages"]?["file *.emlxpart"], 1)
        XCTAssertEqual(obj["file_number_min"] as? Int, 13)
        for leak in [home.path, realRoot, Self.uuidA, Self.store, "INBOX", "Intl", Self.subject, Self.address,
                     "alice@example.com", "Quarterly", "example", "deep"] {
            XCTAssertFalse(text.contains(leak), "the census printed \(leak)")
        }
        try FileManager.default.removeItem(at: home.appendingPathComponent("Library/Mail"))
        let gone = reader().emlxCensus()
        XCTAssertEqual(gone.state, "not_found")
        XCTAssertEqual(gone.shapes.count, 0)
    }

    func testTheProbeCountIsClampedAndAFailureIsAState() throws {
        XCTAssertLessThanOrEqual(reader().emlxProbe(count: 1000).messages.count, MailEmlxLocate.probeMaxCount)
        XCTAssertEqual(reader().emlxProbe(count: 0).messages.count, 1)
        try FileManager.default.removeItem(at: home.appendingPathComponent("Library/Mail"))
        let report = reader().emlxProbe()
        XCTAssertEqual(report.state, "not_found")
        XCTAssertEqual(report.messages, [])
        XCTAssertFalse(report.json().contains(home.path))
    }

    // int-p4r0ks#ac2
    func testTheProbeCountNeverFailsOnABadValue() {
        let d = MailEmlxLocate.probeDefaultCount
        let cases: [([String], Int)] = [
            (["--mail-disk-probe", "--emlx"], d),
            (["--mail-disk-probe", "--emlx", "--emlx-count"], d),
            (["--mail-disk-probe", "--emlx-count", "--emlx"], d),
            (["--emlx-count", "abc"], d),
            (["--emlx-count", ""], d),
            (["--emlx-count", "99999999999999999999999"], d),
            (["--emlx-count", "7"], 7),
            (["--emlx-count", "50"], MailEmlxLocate.probeMaxCount),
            (["--emlx-count", "0"], 1),
            (["--emlx-count", "-3"], 1),
        ]
        for (args, want) in cases { XCTAssertEqual(MailEmlxLocate.probeCount(arguments: args), want, "\(args)") }
    }

    func testSizeClasses() {
        XCTAssertEqual(MailEmlxLocate.sizeClass(0), "<1KB")
        XCTAssertEqual(MailEmlxLocate.sizeClass(1024), "<100KB")
        XCTAssertEqual(MailEmlxLocate.sizeClass(100 * 1024), "<1MB")
        XCTAssertEqual(MailEmlxLocate.sizeClass(1024 * 1024), "<10MB")
        XCTAssertEqual(MailEmlxLocate.sizeClass(10 * 1024 * 1024), "bigger")
    }
}

private extension Result where Failure == MailEmlxReadError {
    var failureToken: String? {
        if case .failure(let error) = self { return error.token }
        return nil
    }
}
