import XCTest
import SQLite3
@testable import BiteCrawlCore
@testable import bite_helper

/// int-20h904: the disk pass of the Mail crawl, over fixture databases and
/// `.emlx` files in a temporary HOME (never the real ~/Library/Mail), with
/// Mail not running and a stand-in app layer that fails on any Apple Event.
final class MailDiskCrawlTests: XCTestCase {
    private var home: URL!
    private var appleEventUses = 0

    private static let t0 = MailDiskFixture.t0
    /// "Now" for the fixture: every dated fixture row is inside the horizon.
    private static let nowMs = (t0 + 1000) * 1000
    private static let inboxA = "imap://\(MailDiskFixture.uuidA)/INBOX"

    override func setUpWithError() throws {
        home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildiskcrawl-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        appleEventUses = 0
        AppleEventSeam.onUse = { [unowned self] bundle in
            self.appleEventUses += 1
            throw BridgeError.internalError("Apple Events used for \(bundle)")
        }
    }

    override func tearDownWithError() throws {
        AppleEventSeam.onUse = nil
        XCTAssertEqual(appleEventUses, 0, "the disk pass sent an Apple Event")
        try? FileManager.default.removeItem(at: home)
    }

    // ── helpers ──

    private final class Collect {
        var batches: [[CrawlRecord]] = []
        var records: [CrawlRecord] { batches.flatMap { $0 }.filter { $0.removed == nil } }
        var removals: [CrawlRecord] { batches.flatMap { $0 }.filter { $0.removed == true } }
        var sink: MailDiskCrawlSink { MailDiskCrawlSink { [unowned self] in self.batches.append($0); return true } }
        func reset() { batches = [] }
    }

    private var snapshot: URL { home.appendingPathComponent("data/\(MailDiskCrawl.snapshotName)") }
    private var source: MailDiskReadSource { MailDiskReadSource(home: home.path, mailRunning: { false }) }

    private func pass(_ sink: MailDiskCrawlSink, body: MailDiskCrawlBody? = { _, _, _ in .success("body") },
                      probe: (() -> MailDiskState)? = nil, nowMs: Int64 = MailDiskCrawlTests.nowMs,
                      rowBudget: Int = MailDiskCrawl.defaultRowBudget, pageRows: Int = MailDiskCrawl.pageRows,
                      snapshotLimit: Int = MailDiskCrawl.maxSnapshotRows,
                      restageAll: Bool = false, storeBody: Bool = true,
                      isCancelled: @escaping () -> Bool = { false },
                      progress: @escaping (Int, Int) -> Void = { _, _ in }) -> MailDiskCrawlResult {
        MailDiskCrawl.run(source: source, probe: probe, body: body, nowMs: { nowMs }, snapshot: snapshot,
                          sink: sink, rowBudget: rowBudget, pageRows: pageRows, snapshotLimit: snapshotLimit,
                          restageAll: restageAll, storeBody: storeBody,
                          isCancelled: isCancelled,
                          progress: progress)
    }

    private func edit(_ sql: String) {
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        defer { sqlite3_close_v2(db) }
        MailDiskFixture.exec(db, sql)
    }

    private func byID(_ records: [CrawlRecord]) -> [String: CrawlRecord] {
        Dictionary(records.map { ($0.id, $0) }, uniquingKeysWith: { _, b in b })
    }

    /// The fixture's live rows inside the horizon: 1, 2, 3, 5, 6, 7, 8, 9, 10,
    /// 12, 14 resolve; 11 is in a mailbox of an account the Accounts
    /// database does not name; 4 is deleted and 13 has no date.
    private static let resolvedLive: Set<String> = ["1", "2", "3", "5", "6", "7", "8", "9", "10", "12", "14"]

    // the pass asks for a body by both candidate numbers, uid first, with the row's facts
    // its file must match, and keys the record by the row id
    func testABodyIsAskedForByTheUidAndTheRowIdAndTheRecordKeepsTheRowId() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        edit("UPDATE messages SET remote_id = 4000 + ROWID")
        var asked: [Int64: MailEmlxIdentity] = [:]
        let collect = Collect()
        _ = pass(collect.sink, body: { rowid, identity, _ in asked[rowid] = identity; return .success("body") })
        XCTAssertEqual(asked[1]?.numbers, [4001, 1])
        XCTAssertEqual(asked[1]?.dateSent, MailDiskFixture.t0 + 100)
        XCTAssertEqual(asked[1]?.sender, "alice@example.com")
        XCTAssertEqual(asked[1]?.messageID, MailDiskFixture.messageID(1))
        for (rowid, identity) in asked { XCTAssertEqual(identity.numbers, [4000 + rowid, rowid]) }
        XCTAssertEqual(Set(byID(collect.records).keys), Self.resolvedLive)
    }

    // asm-w472g6: the crawl's bodies take a file only when it proves to be the row's message
    func testThePassTakesABodyOnlyFromTheRowsOwnFile() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        edit("UPDATE messages SET remote_id = 4000 + ROWID")
        // row 1's uid path holds another message's file; row 2's row-id path holds its own
        try MailDiskFixture.putEmlx(home, mailboxURL: Self.inboxA, rowid: 4001, body: "someone else's words",
                                    messageID: "<someone-else@bite.test>")
        try MailDiskFixture.putEmlx(home, mailboxURL: Self.inboxA, rowid: 2, body: "row two's own words")
        let collect = Collect()
        let result = pass(collect.sink, body: nil)
        let records = byID(collect.records)
        XCTAssertNil(try XCTUnwrap(records["1"]).content)
        XCTAssertEqual(records["2"]?.content, "row two's own words")
        XCTAssertEqual(result.bodiesMissing, 10)
        XCTAssertFalse(collect.records.contains { $0.content == "someone else's words" })
    }

    // ── ac1 ──

    // int-20h904#ac1: with the probe ready the pass stages the Apple Events crawl's record shape from
    // the database and the .emlx files, through the staging batches, with Mail not running and no Apple Event.
    func testThePassStagesAppleEventShapedRecordsFromDiskWithNoAppleEvent() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        try MailDiskFixture.putEmlx(home, mailboxURL: Self.inboxA, rowid: 1, body: "zebra quokka body words",
                                    subject: "Quarterly Report", from: "Alice Smith <alice@example.com>")
        let staging = home.appendingPathComponent("batches", isDirectory: true)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        let seq = SeqCounter(0)

        // the real probe and the real file reader over the fixture
        let result = MailDiskCrawl.run(source: source, nowMs: { Self.nowMs }, snapshot: snapshot,
                                       sink: .staging(staging, jobID: "job", seq: seq))
        XCTAssertNil(result.stopped)
        XCTAssertTrue(result.complete)
        XCTAssertEqual(result.source, "disk")
        XCTAssertEqual(result.rowsRead, 12)
        XCTAssertEqual(result.unresolved, 1)
        XCTAssertEqual(result.recordsStaged, 11)
        XCTAssertEqual(result.bodiesMissing, 10, "only row 1 has a file")
        XCTAssertEqual(result.removed, 0)
        XCTAssertEqual(result.watermark, MailDiskWatermark(rowid: 14, dateMs: (Self.t0 + 20) * 1000))

        var lines: [[String: Any]] = []
        for file in try FileManager.default.contentsOfDirectory(atPath: staging.path).sorted() {
            XCTAssertTrue(file.hasPrefix("job-") && file.hasSuffix(".jsonl"), file)
            let text = try String(contentsOf: staging.appendingPathComponent(file), encoding: .utf8)
            for line in text.split(separator: "\n") {
                lines.append(try XCTUnwrap(JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any]))
            }
        }
        XCTAssertEqual(seq.value, 1, "11 records are one batch")
        let byId = Dictionary(lines.map { ($0["id"] as! String, $0) }, uniquingKeysWith: { a, _ in a })
        XCTAssertEqual(Set(byId.keys), Self.resolvedLive)

        let one = try XCTUnwrap(byId["1"])
        XCTAssertEqual(Set(one.keys), ["app", "id", "account", "container", "title", "content", "participants",
                                       "start_ms", "updated_ms", "read", "flagged"])
        XCTAssertEqual(one["app"] as? String, "mail")
        XCTAssertEqual(one["account"] as? String, "Work")
        XCTAssertEqual(one["container"] as? String, "INBOX")
        XCTAssertEqual(one["title"] as? String, "Quarterly Report")
        XCTAssertEqual(one["content"] as? String, "zebra quokka body words")
        XCTAssertEqual(one["participants"] as? String, "Alice Smith <alice@example.com>, bob@example.com, carol@example.com")
        XCTAssertEqual(one["start_ms"] as? Int64, (Self.t0 + 100) * 1000)
        XCTAssertEqual(one["updated_ms"] as? Int64, (Self.t0 + 100) * 1000)
        XCTAssertEqual(one["read"] as? Bool, false)
        XCTAssertEqual(one["flagged"] as? Bool, false)

        let three = try XCTUnwrap(byId["3"])
        XCTAssertEqual(three["title"] as? String, "Re: quarterly REPORT", "the prefix is part of the title")
        XCTAssertEqual(three["flagged"] as? Bool, true)
        XCTAssertNil(three["content"], "no file: title and sender only")
        let five = try XCTUnwrap(byId["5"])
        XCTAssertEqual(five["container"] as? String, "Sent Mail", "the last decoded path component")
        XCTAssertEqual(five["participants"] as? String, "me@example.com, alice@example.com", "To only, not Cc")
        XCTAssertEqual(byId["6"]?["account"] as? String, "Personal")
        XCTAssertEqual(byId["10"]?["container"] as? String, "INBOX", "a nested INBOX is named like Mail names it")
        XCTAssertEqual(byId["12"]?["title"] as? String, "Grüße von Müller")
    }

    // int-20h904#ac1: no route to Mail in the pass's source beyond the reader's own (the seam above
    // only sees the helper's Scripting Bridge; MailDiskRPCTests pins the general list for this file).
    func testThePassNamesNoAppleEventsCode() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/BiteCrawlCore/MailDiskCrawl.swift")
        let text = try String(contentsOf: url, encoding: .utf8).split(separator: "\n")
            .filter { !$0.trimmingCharacters(in: .whitespaces).hasPrefix("//") }.joined(separator: "\n")
        for token in ["MailAE", "NSAppleEventDescriptor", "AESend", "NSAppleScript", "SBApplication",
                      "Process(", "NSWorkspace", "NSRunningApplication"] {
            XCTAssertFalse(text.contains(token), "MailDiskCrawl must not use \(token)")
        }
    }

    // ── ac3 ──

    // int-20h904#ac3: a 50,000-message fixture is read in one pass, counted in rows, staged in batches
    // of at most 50; a second pass with nothing changed reads the sweep only and stages nothing.
    func testFiftyThousandMessagesInOnePassThenASweepOnly() throws {
        try MailDiskFixture.makeSchema(home)
        try MailDiskFixture.makeAccounts(home)
        let old = Self.t0 - 400 * 86_400
        edit("""
            BEGIN;
            INSERT INTO mailboxes (ROWID, url, unread_count) VALUES (1, '\(Self.inboxA)', 0);
            INSERT INTO addresses (ROWID, address, comment) VALUES (1, 'alice@example.com', 'Alice'), (2, 'bob@example.com', NULL);
            INSERT INTO subjects (ROWID, subject) VALUES (1, 'Bulk');
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50200)
            INSERT INTO messages (ROWID, subject, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                SELECT i, 1, 1, CASE WHEN i <= 100 THEN \(old) ELSE \(Self.t0 - 50_000) + i END, 0, 1, i % 2, 0,
                       CASE WHEN i > 50100 THEN 1 ELSE 0 END FROM n;
            WITH RECURSIVE n(i) AS (SELECT 101 UNION ALL SELECT i + 1 FROM n WHERE i < 50100)
            INSERT INTO recipients (message, address, type, position) SELECT i, 2, 0, 0 FROM n;
            COMMIT;
            """)
        // 100 rows older than the horizon, 50,000 live inside it, 100 deleted
        var batches = 0
        var staged = 0
        var largest = 0
        let counting = MailDiskCrawlSink { batch in
            batches += 1
            staged += batch.count
            largest = max(largest, batch.count)
            return true
        }
        var pages = 0
        let first = pass(counting, progress: { _, _ in pages += 1 })
        XCTAssertNil(first.stopped)
        XCTAssertTrue(first.complete, "complete after one pass, nothing deferred")
        XCTAssertEqual(first.rowsRead, 50_000)
        XCTAssertEqual(first.recordsStaged, 50_000)
        XCTAssertEqual(staged, 50_000)
        XCTAssertEqual(largest, MailDiskCrawl.batchSize, "flushed every 50: no list of all records")
        XCTAssertEqual(batches, 1000)
        XCTAssertEqual(pages, 50, "pages of \(MailDiskCrawl.pageRows) rows")
        XCTAssertEqual(first.watermark?.rowid, 50_100)
        XCTAssertEqual(first.bodiesMissing, 0)

        batches = 0
        staged = 0
        let second = pass(counting)
        XCTAssertNil(second.stopped)
        XCTAssertEqual(second.rowsRead, 50_000, "the sweep reads every live row of the horizon")
        XCTAssertEqual(second.recordsStaged, 0)
        XCTAssertEqual(second.removed, 0)
        XCTAssertEqual(batches, 0)
        XCTAssertEqual(second.watermark, first.watermark)
    }

    // ── ac4 ──

    // int-20h904#ac4: a moved, a deleted and a read-flipped message between two passes: a new record in
    // the new mailbox, removals for the old id and the deleted one, the read flip re-staged.
    func testMovesDeletesAndFlagChangesAtTheNextPass() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        let first = pass(collect.sink)
        XCTAssertEqual(first.recordsStaged, 11)
        XCTAssertEqual(first.removed, 0, "nothing known yet, nothing removed")

        // Mail moves 1 into Archive (a new ROWID, the old row deleted), deletes 2 (row gone), marks 3 read
        edit("""
            INSERT INTO messages (ROWID, subject, subject_prefix, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                VALUES (100, 1, NULL, 1, \(Self.t0 + 100), \(Self.t0 + 101), 4, 0, 0, 0);
            INSERT INTO recipients (message, address, type, position) VALUES (100, 2, 0, 0);
            UPDATE messages SET deleted = 1 WHERE ROWID = 1;
            DELETE FROM messages WHERE ROWID = 2;
            UPDATE messages SET read = 1 WHERE ROWID = 3;
            """)
        let staging = home.appendingPathComponent("batches", isDirectory: true)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        let second = pass(.staging(staging, jobID: "j2", seq: SeqCounter(0)))
        XCTAssertNil(second.stopped)
        XCTAssertEqual(second.recordsStaged, 2)
        XCTAssertEqual(second.removed, 2)
        XCTAssertEqual(second.watermark?.rowid, 100)

        var lines: [[String: Any]] = []
        for file in try FileManager.default.contentsOfDirectory(atPath: staging.path).sorted() {
            let text = try String(contentsOf: staging.appendingPathComponent(file), encoding: .utf8)
            for line in text.split(separator: "\n") {
                lines.append(try XCTUnwrap(JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any]))
            }
        }
        let removals = lines.filter { $0["removed"] != nil }
        let records = lines.filter { $0["removed"] == nil }
        XCTAssertEqual(Set(removals.map { $0["id"] as! String }), ["1", "2"])
        for r in removals {
            XCTAssertEqual(Set(r.keys), ["app", "account", "id", "removed"])
            XCTAssertEqual(r["removed"] as? Bool, true)
            XCTAssertEqual(r["account"] as? String, "Work")
            XCTAssertEqual(r["app"] as? String, "mail")
        }
        let byId = Dictionary(records.map { ($0["id"] as! String, $0) }, uniquingKeysWith: { a, _ in a })
        XCTAssertEqual(Set(byId.keys), ["100", "3"])
        XCTAssertEqual(byId["100"]?["container"] as? String, "Archive")
        XCTAssertEqual(byId["100"]?["title"] as? String, "Quarterly Report")
        XCTAssertEqual(byId["100"]?["participants"] as? String, "Alice Smith <alice@example.com>, bob@example.com")
        XCTAssertEqual(byId["3"]?["read"] as? Bool, true)
        XCTAssertEqual(byId["3"]?["content"] as? String, "body", "re-staged in full, body and all")

        collect.reset()
        let third = pass(collect.sink)
        XCTAssertEqual(third.recordsStaged + third.removed, 0, "the removals are not repeated")
    }

    // int-20h904#ac4: a missing or corrupt snapshot starts over: every live row is staged again and
    // nothing is removed, because nothing is known.
    func testAMissingOrCorruptSnapshotRestagesAllAndRemovesNothing() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        _ = pass(collect.sink)
        edit("UPDATE messages SET deleted = 1 WHERE ROWID IN (1, 2)")

        var bytes = try Data(contentsOf: snapshot)
        bytes[bytes.count / 2] ^= 0xFF
        try bytes.write(to: snapshot)
        collect.reset()
        let corrupt = pass(collect.sink)
        XCTAssertNil(corrupt.stopped)
        XCTAssertEqual(corrupt.removed, 0)
        XCTAssertEqual(Set(collect.records.map(\.id)), Self.resolvedLive.subtracting(["1", "2"]))

        try FileManager.default.removeItem(at: snapshot)
        edit("UPDATE messages SET deleted = 1 WHERE ROWID = 3")
        collect.reset()
        let missing = pass(collect.sink)
        XCTAssertEqual(missing.removed, 0)
        XCTAssertEqual(Set(collect.records.map(\.id)), Self.resolvedLive.subtracting(["1", "2", "3"]))

        try Data("BMDS".utf8).write(to: snapshot)
        collect.reset()
        XCTAssertEqual(pass(collect.sink).removed, 0, "a short file is no snapshot")
    }

    // int-20h904#ac4: a row that leaves the horizon is dropped from the snapshot without a removal.
    func testRowsLeavingTheHorizonAreDroppedWithoutARemoval() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        _ = pass(collect.sink)
        collect.reset()
        let later = pass(collect.sink, nowMs: Self.nowMs + 400 * 86_400_000)
        XCTAssertNil(later.stopped)
        XCTAssertEqual(later.rowsRead, 0)
        XCTAssertEqual(later.removed, 0)
        XCTAssertTrue(collect.batches.isEmpty)
        XCTAssertEqual(MailDiskSnapshot.load(snapshot)?.rows.count, 0)
    }

    // int-20h904#ac4: an account renamed in the Accounts database changes the key: every row is staged
    // under the new name and removed under the old one.
    func testARenamedAccountRestagesUnderTheNewNameAndRemovesTheOld() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home, rows: [(MailDiskFixture.uuidA, "Job", "work@example.com"),
                                                       (MailDiskFixture.uuidB, "Personal", "me@example.org")])
        let collect = Collect()
        _ = pass(collect.sink)
        let db = MailDiskFixture.openRW(MailDiskFixture.accountsURL(home))
        MailDiskFixture.exec(db, "UPDATE ZACCOUNT SET ZACCOUNTDESCRIPTION = 'Work' WHERE ZACCOUNTDESCRIPTION = 'Job'")
        sqlite3_close_v2(db)
        collect.reset()
        let second = pass(collect.sink)
        let moved = Self.resolvedLive.subtracting(["6"])
        XCTAssertEqual(Set(collect.records.map(\.id)), moved)
        XCTAssertTrue(collect.records.allSatisfy { $0.account == "Work" })
        XCTAssertEqual(Set(collect.removals.map(\.id)), moved)
        XCTAssertTrue(collect.removals.allSatisfy { $0.account == "Job" })
        XCTAssertEqual(second.removed, moved.count)
        // int-20h904#ac4: removals in batches of their own, after every record batch (dec-0zw4ws)
        let kinds = collect.batches.map { batch -> Bool in
            XCTAssertTrue(batch.allSatisfy { ($0.removed == true) == (batch.first?.removed == true) },
                          "a batch mixes records and removals")
            return batch.first?.removed == true
        }
        XCTAssertEqual(kinds, kinds.sorted { !$0 && $1 }, "a removal batch came before a record batch")
    }

    // int-20h904#ac4: an account the Accounts database stops naming is not a deletion: its live rows
    // are neither removed nor staged again.
    func testAnAccountThatStopsResolvingIsNeitherRemovedNorRestaged() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        _ = pass(collect.sink)
        let db = MailDiskFixture.openRW(MailDiskFixture.accountsURL(home))
        MailDiskFixture.exec(db, "DELETE FROM ZACCOUNT WHERE ZIDENTIFIER = '\(MailDiskFixture.uuidB)'")
        sqlite3_close_v2(db)
        collect.reset()
        let second = pass(collect.sink)
        XCTAssertNil(second.stopped)
        XCTAssertEqual(second.unresolved, 2, "row 6 of the account and row 11 of the orphan")
        XCTAssertTrue(collect.batches.isEmpty, "no removal and no record")
        XCTAssertEqual(MailDiskSnapshot.load(snapshot)?.rows[6]?.account, "Personal", "carried over as it was")
    }

    /// `n` live messages in account A's INBOX, ROWIDs 1...n, inside the horizon.
    private func makeBulk(_ n: Int) throws {
        try MailDiskFixture.makeSchema(home)
        try MailDiskFixture.makeAccounts(home)
        edit("""
            INSERT INTO mailboxes (ROWID, url, unread_count) VALUES (1, '\(Self.inboxA)', 0);
            INSERT INTO addresses (ROWID, address, comment) VALUES (1, 'alice@example.com', NULL);
            INSERT INTO subjects (ROWID, subject) VALUES (1, 'Bulk');
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(n))
            INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted)
                SELECT i, 1, 1, \(Self.t0) + i, 1, 0, 0, 0 FROM n;
            """)
    }

    // int-20h904#ac4: removals of more than half a large snapshot, or of every live row, look like a
    // broken read: nothing is removed and the snapshot and the watermark stay; 30% is genuine.
    func testAMassRemovalStopsThePassAndAGenuineOneDoesNot() throws {
        try makeBulk(200)
        let collect = Collect()
        let first = pass(collect.sink)
        XCTAssertEqual(first.recordsStaged, 200)
        let before = try Data(contentsOf: snapshot)

        edit("UPDATE messages SET deleted = 1 WHERE ROWID <= 120")
        collect.reset()
        let most = pass(collect.sink)
        XCTAssertEqual(most.stopped, .suspiciousRemoval)
        XCTAssertEqual(most.stopped?.token, "suspicious_removal")
        XCTAssertTrue(collect.removals.isEmpty)
        XCTAssertEqual(most.watermark, first.watermark)
        XCTAssertEqual(try Data(contentsOf: snapshot), before)

        // every row out of the horizon at once: no live row left
        collect.reset()
        let none = pass(collect.sink, nowMs: Self.nowMs + 400 * 86_400_000)
        XCTAssertEqual(none.stopped, .suspiciousRemoval)
        XCTAssertEqual(try Data(contentsOf: snapshot), before)

        edit("UPDATE messages SET deleted = 0 WHERE ROWID > 60; UPDATE messages SET deleted = 1 WHERE ROWID <= 60")
        collect.reset()
        let genuine = pass(collect.sink)
        XCTAssertNil(genuine.stopped)
        XCTAssertEqual(genuine.removed, 60)
        XCTAssertEqual(collect.removals.count, 60)
    }

    // int-20h904#ac4: a changed row whose indexed body cannot be read this pass is not staged over it;
    // the change lands at the next pass, body and all.
    func testAChangedRowWithAnUnreadableIndexedBodyIsHeldForTheNextPass() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        _ = pass(collect.sink)
        edit("UPDATE messages SET read = 1 WHERE ROWID = 3")
        collect.reset()
        let held = pass(collect.sink, body: { rowid, _, _ in rowid == 3 ? .failure(.unreadable) : .success("body") })
        XCTAssertNil(held.stopped)
        XCTAssertTrue(collect.records.isEmpty, "no content-less record over the indexed body")
        XCTAssertEqual(held.held, 1)
        XCTAssertEqual(held.bodiesMissing, 1)

        collect.reset()
        _ = pass(collect.sink)
        XCTAssertEqual(collect.records.map(\.id), ["3"])
        XCTAssertEqual(collect.records.first?.read, true)
        XCTAssertEqual(collect.records.first?.content, "body")
    }

    // int-20h904#ac3: a snapshot that would outgrow its limit is not written and the watermark stays.
    func testASnapshotOverItsLimitIsNotWritten() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        var pages = 0
        let r = pass(collect.sink, pageRows: 2, snapshotLimit: 12, progress: { _, _ in
            pages += 1
            // rows arrive after the ready check counted 12
            if pages == 1 {
                self.edit("""
                    INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES
                        (301, 1, 1, \(Self.t0 + 700), 1, 0, 0, 0), (302, 1, 1, \(Self.t0 + 700), 1, 0, 0, 0)
                    """)
            }
        })
        XCTAssertEqual(r.stopped, .tooManyRows)
        XCTAssertNil(r.watermark)
        XCTAssertFalse(FileManager.default.fileExists(atPath: snapshot.path))
    }

    // int-20h904#ac3: mailboxes of accounts the Accounts database does not name are remembered for the
    // pass: that database is read once, however many pages hold such rows.
    func testTheAccountsDatabaseIsReadOncePerPass() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        edit("""
            INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES
                (401, 1, 1, \(Self.t0 + 700), 6, 0, 0, 0), (402, 1, 1, \(Self.t0 + 700), 6, 0, 0, 0),
                (403, 1, 1, \(Self.t0 + 700), 6, 0, 0, 0), (404, 1, 1, \(Self.t0 + 700), 6, 0, 0, 0)
            """)
        var reads = 0
        MailDiskCrawl.onAccountsRead = { reads += 1 }
        defer { MailDiskCrawl.onAccountsRead = nil }
        let collect = Collect()
        let r = pass(collect.sink, pageRows: 1)
        XCTAssertNil(r.stopped)
        XCTAssertEqual(r.unresolved, 5)
        XCTAssertEqual(reads, 1)
    }

    // ── fallbacks ──

    // int-20h904#ac1: a probe that is not ready stages nothing and says why, in the reader's tokens.
    func testANotReadyProbeStagesNothing() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        for state in [MailDiskState.noAccess, .unknownSchema, .notFound] {
            let r = pass(collect.sink, probe: { state })
            XCTAssertEqual(r.stopped?.token, state.rawValue)
            XCTAssertEqual(r.rowsRead, 0)
        }
        XCTAssertTrue(collect.batches.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: snapshot.path))

        // the real probe over a HOME with no Mail folder
        let empty = home.appendingPathComponent("empty-home", isDirectory: true)
        try FileManager.default.createDirectory(at: empty, withIntermediateDirectories: true)
        let r = MailDiskCrawl.run(source: MailDiskReadSource(home: empty.path, mailRunning: { false }),
                                  nowMs: { Self.nowMs }, snapshot: snapshot, sink: collect.sink)
        XCTAssertEqual(r.stopped, .notFound)
        XCTAssertTrue(collect.batches.isEmpty)
    }

    // int-20h904#ac1: no account names, no pass: the worker falls back.
    func testUnavailableAccountNamesStopThePassBeforeAnythingIsStaged() throws {
        try MailDiskFixture.makeFixture(home)
        let collect = Collect()
        let r = pass(collect.sink)
        XCTAssertEqual(r.stopped, .accountNamesUnavailable)
        XCTAssertEqual(r.stopped?.token, "account_names_unavailable")
        XCTAssertTrue(collect.batches.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: snapshot.path))
    }

    // int-20h904#ac4: a read error mid-pass stops it with the reader's token and leaves the
    // watermark and the snapshot as they were.
    func testAReadErrorMidPassLeavesTheWatermarkAndTheSnapshot() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        let first = pass(collect.sink)
        let before = try Data(contentsOf: snapshot)
        edit("INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES (200, 1, 1, \(Self.t0 + 600), 1, 0, 0, 0)")

        var pages = 0
        let broken = pass(collect.sink, pageRows: 2, progress: { _, _ in
            pages += 1
            if pages == 1 { self.edit("DROP TABLE subjects") }
        })
        XCTAssertEqual(broken.stopped, .unknownSchema)
        XCTAssertEqual(broken.watermark, first.watermark)
        XCTAssertEqual(try Data(contentsOf: snapshot), before)
    }

    // int-20h904#ac1: a cancel between pages stops cleanly and writes no snapshot.
    func testACancelStopsCleanly() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        var pages = 0
        let r = pass(collect.sink, pageRows: 2, isCancelled: { pages >= 1 }, progress: { _, _ in pages += 1 })
        XCTAssertEqual(r.stopped, .cancelled)
        XCTAssertEqual(r.rowsRead, 2)
        XCTAssertNil(r.watermark)
        XCTAssertFalse(FileManager.default.fileExists(atPath: snapshot.path))
    }

    // int-20h904#ac1: a failed batch write stops the pass and keeps the snapshot unwritten.
    func testAFailedWriteStopsThePass() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let r = pass(MailDiskCrawlSink { _ in false })
        XCTAssertEqual(r.stopped, .writeFailed)
        XCTAssertFalse(FileManager.default.fileExists(atPath: snapshot.path))
    }

    /// A `.partial.emlx` for row `rowid` whose text part Mail emptied out.
    private func putPartialWithoutText(rowid: Int64) throws {
        let dir = try MailDiskFixture.messagesFolder(home, mailboxURL: Self.inboxA, rowid: rowid)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let message = "Message-ID: \(MailDiskFixture.messageID(rowid))\r\nSubject: s\r\nFrom: a@example.com\r\n"
            + "Content-Type: text/plain\r\nX-Apple-Content-Length: 80\r\n\r\n"
        try Data("\(message.utf8.count)\n\(message)".utf8).write(to: dir.appendingPathComponent("\(rowid).partial.emlx"))
    }

    // int-20h904#ac1 int-p4r0ks#ac2: a partial .emlx without its text, or a missing one, is staged
    // title-only and re-read at the next pass; the body arrives in a re-staged record.
    func testAMissingOrPartialBodyIsStagedTitleOnlyAndReadAgain() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        try putPartialWithoutText(rowid: 1)
        let collect = Collect()
        let first = pass(collect.sink, body: nil)
        let one = try XCTUnwrap(byID(collect.records)["1"])
        XCTAssertNil(one.content)
        XCTAssertEqual(one.title, "Quarterly Report")
        XCTAssertEqual(one.participants, "Alice Smith <alice@example.com>, bob@example.com, carol@example.com")
        XCTAssertEqual(first.bodiesMissing, 11)

        try MailDiskFixture.putEmlx(home, mailboxURL: Self.inboxA, rowid: 1, body: "whole body now")
        try FileManager.default.removeItem(at: MailDiskFixture.messagesFolder(home, mailboxURL: Self.inboxA, rowid: 1)
            .appendingPathComponent("1.partial.emlx"))
        collect.reset()
        let second = pass(collect.sink, body: nil)
        XCTAssertEqual(collect.records.map(\.id), ["1"], "only the body that arrived is staged again")
        XCTAssertEqual(collect.records.first?.content, "whole body now")
        XCTAssertEqual(second.bodiesMissing, 10, "the others were read again and are still missing")

        collect.reset()
        XCTAssertEqual(pass(collect.sink, body: nil).recordsStaged, 0)
    }

    // asm-r7d5kp: the crawl's body reader serves a partial file that holds the text, through the
    // same rule as mail.disk_message_get, and refuses one whose text part is emptied out
    func testTheBodyReaderServesAPartialFileThatHoldsTheText() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.putEmlx(home, mailboxURL: Self.inboxA, rowid: 1, body: "text of a partial file", partial: true)
        try putPartialWithoutText(rowid: 2)
        let read = MailDiskCrawl.fileBodies(source: source)
        func row(_ id: Int64) -> MailEmlxIdentity {
            MailEmlxIdentity(rowid: id, remoteID: id, dateSent: nil, sender: nil, messageID: MailDiskFixture.messageID(id))
        }
        XCTAssertEqual(try read(1, row(1), Self.inboxA).get(), "text of a partial file")
        XCTAssertEqual(read(2, row(2), Self.inboxA).failureToken, "partial")
        XCTAssertEqual(read(3, row(3), Self.inboxA).failureToken, "missing")
    }

    // int-20h904#ac1: a body that never arrives is read at most maxBodyRetries times.
    func testAMissingBodyIsRetriedABoundedNumberOfTimes() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        var asked = 0
        let body: MailDiskCrawlBody = { rowid, _, _ in
            if rowid == 2 { asked += 1; return .failure(.missing) }
            return .success("b")
        }
        let collect = Collect()
        for _ in 0..<(Int(MailDiskCrawl.maxBodyRetries) + 3) { _ = pass(collect.sink, body: body) }
        XCTAssertEqual(asked, Int(MailDiskCrawl.maxBodyRetries))
        XCTAssertEqual(collect.records.filter { $0.id == "2" }.count, 1, "staged once, title-only")
    }

    // asm-zzzgf9: a pass with bodies off (`--no-body`) reads no message file and stages every row
    // title-only, and queues no body retry: the indexer's next pass, with bodies, reads none of
    // them back by itself. A changed row is staged title-only while bodies are off, its indexed
    // body included (ingest drops Mail bodies while the marker holds anyway); with bodies back a
    // row that changes again is read with its body, and a `--full` with bodies (every row staged
    // again) brings them all back.
    func testABodyOffPassQueuesNoBodyRetryForALaterPassWithBodies() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        var asked = 0
        let body: MailDiskCrawlBody = { _, _, _ in asked += 1; return .success("body") }
        let collect = Collect()

        let off = pass(collect.sink, body: body, storeBody: false)
        XCTAssertNil(off.stopped)
        XCTAssertEqual(asked, 0, "no message file is read with bodies off")
        XCTAssertEqual(Set(collect.records.map(\.id)), Self.resolvedLive)
        XCTAssertTrue(collect.records.allSatisfy { $0.content == nil }, "title-only")
        XCTAssertEqual(off.bodiesMissing, 0, "a body that was not wanted is not missing")

        // the indexer's next pass, with bodies: nothing is read again
        collect.reset()
        let normal = pass(collect.sink, body: body)
        XCTAssertNil(normal.stopped)
        XCTAssertEqual(normal.recordsStaged, 0)
        XCTAssertEqual(asked, 0, "no body retry was queued")
        for _ in 0..<Int(MailDiskCrawl.maxBodyRetries) { _ = pass(collect.sink, body: body) }
        XCTAssertEqual(asked, 0, "nor on any later pass")
        XCTAssertTrue(collect.records.isEmpty)

        // a row first staged with bodies on has its body; changed with bodies off it is staged
        // title-only, not held: the body is meant to go
        edit("INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES (200, 1, 1, \(Self.t0 + 600), 1, 0, 0, 0)")
        _ = pass(collect.sink, body: body)
        XCTAssertEqual(collect.records.map(\.id), ["200"])
        XCTAssertEqual(collect.records.first?.content, "body")
        XCTAssertEqual(asked, 1)
        edit("UPDATE messages SET read = 1 WHERE ROWID IN (1, 200)")
        collect.reset()
        let changed = pass(collect.sink, body: body, storeBody: false)
        XCTAssertEqual(changed.held, 0, "nothing is held with bodies off")
        XCTAssertEqual(Set(collect.records.map(\.id)), ["1", "200"], "each change is staged title-only")
        XCTAssertTrue(collect.records.allSatisfy { $0.content == nil })
        XCTAssertEqual(asked, 1)

        // bodies back: an unchanged row is not read again, a row that changes again is
        collect.reset()
        XCTAssertEqual(pass(collect.sink, body: body).recordsStaged, 0)
        edit("UPDATE messages SET flagged = 1 WHERE ROWID = 200")
        _ = pass(collect.sink, body: body)
        XCTAssertEqual(collect.records.map(\.id), ["200"])
        XCTAssertEqual(collect.records.first?.content, "body", "a changed row is read with its body")
        XCTAssertEqual(asked, 2)

        // a rebuild with bodies (`--full`: every live row again) brings them back
        collect.reset()
        let full = pass(collect.sink, body: body, restageAll: true)
        XCTAssertNil(full.stopped)
        XCTAssertEqual(Set(collect.records.map(\.id)), Self.resolvedLive.union(["200"]))
        XCTAssertTrue(collect.records.allSatisfy { $0.content == "body" })
        XCTAssertEqual(collect.records.first { $0.id == "200" }?.read, true)
    }

    // int-20h904#ac3: a row budget defers the rest to later passes, which finish the job.
    func testTheRowBudgetDefersTheRestToALaterPass() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let collect = Collect()
        let first = pass(collect.sink, rowBudget: 4, pageRows: 3)
        XCTAssertNil(first.stopped)
        XCTAssertFalse(first.complete)
        XCTAssertEqual(first.recordsStaged, 4)
        XCTAssertEqual(first.deferred, 7)
        var passes = 1
        var last = first
        while !last.complete && passes < 10 {
            last = pass(collect.sink, rowBudget: 4, pageRows: 3)
            passes += 1
        }
        XCTAssertTrue(last.complete)
        XCTAssertEqual(passes, 3)
        XCTAssertEqual(Set(collect.records.map(\.id)), Self.resolvedLive)
        XCTAssertEqual(collect.records.count, 11, "nothing staged twice")
        XCTAssertTrue(collect.removals.isEmpty)
    }

    // ── the snapshot ──

    func testTheSnapshotRoundTripsIsPrivateAndRefusesAnotherVersion() throws {
        let snap = MailDiskSnapshot(
            watermark: MailDiskWatermark(rowid: 9, dateMs: 9000),
            rows: [9: .init(mailbox: 1, dateSec: 9, account: "Work", read: true, flagged: false, bodyTries: 0),
                   3: .init(mailbox: 2, dateSec: 3, account: "Personäl", read: false, flagged: true, bodyTries: 5)])
        XCTAssertTrue(snap.write(to: snapshot))
        XCTAssertEqual(MailDiskSnapshot.load(snapshot), snap)
        let perms = try FileManager.default.attributesOfItem(atPath: snapshot.path)[.posixPermissions] as? Int
        XCTAssertEqual(perms, 0o600)
        var other = snap.encoded()
        other[4] = 2
        XCTAssertNil(MailDiskSnapshot.decode(other))
        XCTAssertNil(MailDiskSnapshot.decode(snap.encoded() + Data([0])))
        XCTAssertEqual(MailDiskSnapshot(watermark: nil, rows: [:]).encoded().count, 8 + 16 + 4 + 4 + 8)
    }

    func testStopTokensAreStable() {
        XCTAssertEqual(Set(MailDiskCrawlStop.allCases.map(\.token)),
                       ["no_access", "not_found", "unknown_schema", "open_failed", "account_names_unavailable",
                        "too_many_rows", "suspicious_removal", "query_error", "write_failed", "snapshot_write_failed",
                        "cancelled"])
        for error in MailDiskReadError.allCases {
            XCTAssertEqual(MailDiskCrawlStop(error).token, error.token)
        }
    }
}

private extension Result where Failure == MailEmlxReadError {
    var failureToken: String? {
        if case .failure(let error) = self { return error.token }
        return nil
    }
}
