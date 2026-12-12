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

    private static func emlxBytes() -> Data {
        let message = "Subject: \(subject)\r\nFrom: Fixture Person <\(address)>\r\nTo: x@example.com\r\n"
            + "Content-Type: text/plain\r\n\r\nhello body\r\n"
        let plist = "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>\n"
        return Data("\(message.utf8.count)\n\(message)\(plist)".utf8)
    }

    @discardableResult
    private func put(_ dir: URL, _ name: String, _ data: Data = emlxBytes()) throws -> URL {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent(name)
        try data.write(to: url)
        return url
    }

    private func reader() -> MailDiskReader {
        MailDiskReader(source: MailDiskReadSource(home: home.path, mailRunning: { false }))
    }

    private func failure(_ rowid: Int64, layout: MailEmlxLayout = .standard, bounds: MailEmlxSearchBounds = .standard,
                         file: StaticString = #filePath, line: UInt = #line) -> MailEmlxReadError? {
        do {
            _ = try reader().emlx(rowid: rowid, layout: layout, bounds: bounds)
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
    func testTheBoundedSearchFindsAFileAtAnUnexpectedDepth() throws {
        try put(inbox.appendingPathComponent("\(Self.store)/Data/1/2/3/Messages"), "49371.emlx")
        let got = try reader().emlx(rowid: Self.rowid)
        XCTAssertEqual(got.via, .search)
        XCTAssertEqual(got.data, Self.emlxBytes())
    }

    func testTheSearchStopsAtItsBounds() throws {
        try put(inbox.appendingPathComponent("\(Self.store)/Data/1/2/3/Messages"), "49371.emlx")
        let url = "imap://\(Self.uuidA)/INBOX"
        func locate(_ bounds: MailEmlxSearchBounds, _ budget: MailDiskBudget) -> Result<MailEmlxLocation, MailEmlxReadError> {
            MailEmlxLocate.locate(rowid: Self.rowid, mailboxURL: url, root: realRoot, bounds: bounds, budget: budget)
        }
        let standard = MailEmlxSearchBounds.standard
        if case .success(let found) = locate(standard, budget()) {
            XCTAssertEqual(found.via, .search)
            XCTAssertEqual(Array(found.relative.suffix(7)), [Self.store, "Data", "1", "2", "3", "Messages", "49371.emlx"])
        } else { XCTFail("the standard bounds find it") }
        var shallow = standard; shallow.maxDepth = 4
        XCTAssertEqual(locate(shallow, budget()).failureToken, "missing")
        var few = standard; few.maxDirs = 3
        XCTAssertEqual(locate(few, budget()).failureToken, "missing")
        var narrow = standard; narrow.maxEntriesPerDir = 0
        XCTAssertEqual(locate(narrow, budget()).failureToken, "missing")
        XCTAssertEqual(locate(standard, budget(ms: 0)).failureToken, "missing")
    }

    // ── ac2: partial and missing ──

    // int-p4r0ks#ac2
    func testOnlyAPartialFileIsPartial() throws {
        try put(computedDir, "49371.partial.emlx")
        XCTAssertEqual(failure(Self.rowid), .partial)
    }

    // int-p4r0ks#ac2
    func testAPartialFileFoundBySearchIsPartialAndAFullOneWins() throws {
        try put(inbox.appendingPathComponent("\(Self.store)/Data/7/Messages"), "49371.partial.emlx")
        XCTAssertEqual(failure(Self.rowid), .partial)
        try put(inbox.appendingPathComponent("\(Self.store)/Data/8/Messages"), "49371.emlx")
        XCTAssertEqual(try reader().emlx(rowid: Self.rowid).via, .search)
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

        // a folder loop met by the search is never entered: the search ends,
        // and a link met with no file found is malformed, not missing
        try fm.removeItem(at: inbox)
        let data = inbox.appendingPathComponent("\(Self.store)/Data")
        try fm.createDirectory(at: data, withIntermediateDirectories: true)
        try fm.createSymbolicLink(atPath: data.appendingPathComponent("again").path, withDestinationPath: ".")
        try fm.createSymbolicLink(atPath: data.appendingPathComponent("up").path, withDestinationPath: "..")
        XCTAssertEqual(failure(Self.rowid), .malformed)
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
        let url = "imap://\(Self.uuidA)/INBOX"
        func found() throws -> MailEmlxLocation {
            try MailEmlxLocate.locate(rowid: Self.rowid, mailboxURL: url, root: realRoot, budget: budget()).get()
        }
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
        let loc = try MailEmlxLocate.locate(rowid: Self.rowid, mailboxURL: "imap://\(Self.uuidA)/INBOX",
                                            root: realRoot, budget: budget()).get()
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
        // a folder cap well below the other entries: they are not folders, so
        // reading goes on to the store
        var bounds = MailEmlxSearchBounds.standard
        bounds.maxEntriesPerDir = 100
        XCTAssertEqual(try reader().emlx(rowid: Self.rowid, bounds: bounds).via, .computed)
        XCTAssertEqual(try reader().emlx(rowid: Self.rowid).via, .computed)
    }

    // int-p4r0ks#ac2
    func testAFullFileElsewhereWinsOverAComputedPartial() throws {
        try put(computedDir, "49371.partial.emlx")
        try put(inbox.appendingPathComponent("\(Self.store)/Data/1/2/Messages"), "49371.emlx")
        let got = try reader().emlx(rowid: Self.rowid)
        XCTAssertEqual(got.via, .search)
        XCTAssertEqual(got.data, Self.emlxBytes())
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
        XCTAssertEqual(messages.map { $0["kind"] as? String }, ["missing", "missing", "missing", "emlx", "partial", "emlx"])
        XCTAssertEqual(messages.map { $0["reason"] as? String }, ["malformed", "malformed", "missing", nil, "partial", nil])
        XCTAssertEqual(messages[3]["shape"] as? String, "uuid/mbox/guid/Data/digit/digit/Messages/ROWID.emlx")
        XCTAssertEqual(messages[3]["via"] as? String, "computed")
        XCTAssertEqual(messages[3]["size"] as? String, "<1KB")
        XCTAssertEqual(messages[4]["shape"] as? String, "uuid/mbox/guid/Data/Messages/ROWID.partial.emlx")
        XCTAssertEqual(messages[5]["shape"] as? String, "uuid/mbox/guid/name/name/Messages/ROWID.emlx")
        XCTAssertEqual(messages[5]["via"] as? String, "search")
        XCTAssertEqual(messages[0]["found"] as? Bool, false)

        for leak in [home.path, realRoot, Self.uuidA, Self.store, "INBOX", "Intl", "49371", "50001", Self.subject,
                     Self.address, "alice@example.com", "Quarterly", "example"] {
            XCTAssertFalse(text.contains(leak), "the probe printed \(leak)")
        }
    }

    // Mail names an IMAP message's file by remote_id (its uid), in the digit
    // folders of that number; the row id is used only when there is none.
    func testAMessageWithARemoteIdIsFoundByItNotByItsRowId() throws {
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        MailDiskFixture.exec(db, "UPDATE messages SET remote_id = 1446 WHERE ROWID = \(Self.rowid)")
        sqlite3_close_v2(db)
        // a file under the row id is not this message's
        try put(computedDir, "\(Self.rowid).emlx")
        XCTAssertThrowsError(try reader().emlx(rowid: Self.rowid)) {
            XCTAssertEqual($0 as? MailEmlxReadError, .missing)
        }
        let dir = vFolder.appendingPathComponent("\(Self.uuidA)/INBOX.mbox/\(Self.store)/Data/1/Messages")
        try put(dir, "1446.emlx")
        XCTAssertEqual(try reader().emlx(rowid: Self.rowid).via, .computed)
        let report = reader().emlxProbe(count: 20)
        let found = try XCTUnwrap(report.messages.first { $0.found })
        XCTAssertEqual(found.shape, "uuid/mbox/guid/Data/digit/Messages/ROWID.emlx")
        XCTAssertEqual(found.via, "computed")
    }

    func testARowIdNamesTheFileOnlyOutsideImap() {
        XCTAssertEqual(MailEmlxLocate.fileNumber(rowid: 7, remoteID: 1446, mailboxURL: "imap://a/INBOX"), 1446)
        XCTAssertEqual(MailEmlxLocate.fileNumber(rowid: 7, remoteID: 0, mailboxURL: "imap://a/INBOX"), 0)
        XCTAssertEqual(MailEmlxLocate.fileNumber(rowid: 7, remoteID: 0, mailboxURL: "local://a/Sent"), 7)
    }

    func testAnImapMessageWithNoUidTakesNoFile() throws {
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        MailDiskFixture.exec(db, "UPDATE messages SET remote_id = 0 WHERE ROWID = \(Self.rowid)")
        sqlite3_close_v2(db)
        try put(computedDir, "\(Self.rowid).emlx")
        XCTAssertThrowsError(try reader().emlx(rowid: Self.rowid)) {
            XCTAssertEqual($0 as? MailEmlxReadError, .missing)
        }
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

    func testTheSameNameInTwoStoreFoldersIsNoMessage() throws {
        try put(computedDir, "\(Self.rowid).emlx")
        try put(inbox.appendingPathComponent("D0FFEE00-1111-4222-8333-444455556666/Data/9/4/Messages"), "\(Self.rowid).emlx")
        XCTAssertThrowsError(try reader().emlx(rowid: Self.rowid)) {
            XCTAssertEqual($0 as? MailEmlxReadError, .missing)
        }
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
        XCTAssertEqual(found["files_named_by_an_id"], "2") // the row id and the uid the fixture gives it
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
