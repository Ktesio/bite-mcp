import XCTest
@testable import BiteCrawlCore

/// int-6e1r07#ac2: the crawl worker records how each mirror's run ended in
/// crawl-state.json under `mirrors`, so `bite index status` can say which
/// sources are current and, when one is not, why. Pure state-file pins: the
/// state path is pointed at a scratch file, and no framework is asked for
/// anything.
final class MirrorRecordTests: XCTestCase {
    private var scratch: URL!

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-mirrors-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = scratch.appendingPathComponent("crawl-state.json")
        MirrorLog.shared.reset()
    }

    override func tearDownWithError() throws {
        MailCrawler.statePathOverride = nil
        MirrorLog.shared.reset()
        try? FileManager.default.removeItem(at: scratch)
    }

    private func write(_ jobID: String, _ state: String) {
        MailCrawler.writeState(jobID: jobID, state: state, processed: 3, found: 3, window: nil)
    }

    /// The whole state file, decoded.
    private func stateFile() throws -> [String: Any] {
        let data = try Data(contentsOf: MailCrawler.statePath())
        return try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    private func record() throws -> [String: Any] {
        try XCTUnwrap(try stateFile()["mirrors"] as? [String: Any])
    }

    private func entry(_ source: String) throws -> [String: Any] {
        try XCTUnwrap(try record()[source] as? [String: Any])
    }

    /// One entry has the same four keys whatever happened, and nothing else.
    private func assertEntryKeys(_ entry: [String: Any], file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(Set(entry.keys), ["synced", "reason", "at_ms", "rows"], file: file, line: line)
    }

    // ── a pass begins ──

    func testAPassBeginsWithEveryMirrorPending() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        write("crawl-1", "running")

        let record = try record()
        XCTAssertEqual(record["job_id"] as? String, "crawl-1")
        let sources = Set(record.keys).subtracting(["job_id"])
        XCTAssertEqual(sources, Set(MirrorLog.sources))
        XCTAssertEqual(MirrorLog.sources, ["calendar", "reminders", "contacts"])
        for source in MirrorLog.sources {
            let entry = try entry(source)
            assertEntryKeys(entry)
            XCTAssertEqual(entry["synced"] as? Bool, false, source)
            XCTAssertEqual(entry["reason"] as? String, "pending", source)
            XCTAssertEqual(entry["at_ms"] as? Int64, 1_000, source)
            XCTAssertTrue(entry["rows"] is NSNull, source)
        }
    }

    // ── a mirror records its run ──

    func testAMirrorOverwritesOnlyItsOwnEntryAndEveryWriteCarriesTheRecord() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        write("crawl-1", "running")
        MirrorLog.shared.set("calendar", atMs: 2_000, outcome: .synced(rows: 12))
        // a heartbeat of the Mail walk, written after the mirror: carries it
        write("crawl-1", "running")

        var calendar = try entry("calendar")
        assertEntryKeys(calendar)
        XCTAssertEqual(calendar["synced"] as? Bool, true)
        XCTAssertTrue(calendar["reason"] is NSNull)
        XCTAssertEqual(calendar["at_ms"] as? Int64, 2_000)
        XCTAssertEqual(calendar["rows"] as? Int, 12)
        // the mirrors that have not run are still pending
        XCTAssertEqual(try entry("reminders")["reason"] as? String, "pending")
        XCTAssertEqual(try entry("contacts")["reason"] as? String, "pending")

        MirrorLog.shared.set("reminders", atMs: 3_000, outcome: .denied)
        write("crawl-1", "done")

        let reminders = try entry("reminders")
        XCTAssertEqual(reminders["synced"] as? Bool, false)
        XCTAssertEqual(reminders["reason"] as? String, "needs_permission")
        XCTAssertEqual(reminders["at_ms"] as? Int64, 3_000)
        XCTAssertTrue(reminders["rows"] is NSNull)
        // the terminal write carries the whole record, untouched elsewhere
        XCTAssertEqual(try entry("calendar")["rows"] as? Int, 12)
        XCTAssertEqual(try entry("contacts")["reason"] as? String, "pending")
        XCTAssertEqual(try stateFile()["state"] as? String, "done")
    }

    func testEachWayARunCanEndHasItsOwnWord() {
        func entry(_ outcome: MirrorOutcome) -> [String: Any] {
            MirrorLog.entry(atMs: 7, outcome: outcome)
        }
        for outcome in [MirrorOutcome.pending, .denied, .timedOut, .writeFailed] {
            let made = entry(outcome)
            assertEntryKeys(made)
            XCTAssertEqual(made["synced"] as? Bool, false)
            XCTAssertTrue(made["rows"] is NSNull)
            XCTAssertEqual(made["at_ms"] as? Int64, 7)
        }
        XCTAssertEqual(entry(.pending)["reason"] as? String, "pending")
        XCTAssertEqual(entry(.denied)["reason"] as? String, "needs_permission")
        XCTAssertEqual(entry(.timedOut)["reason"] as? String, "timeout")
        XCTAssertEqual(entry(.writeFailed)["reason"] as? String, "write_failed")

        let synced = entry(.synced(rows: 40))
        assertEntryKeys(synced)
        XCTAssertEqual(synced["synced"] as? Bool, true)
        XCTAssertTrue(synced["reason"] is NSNull)
        XCTAssertEqual(synced["rows"] as? Int, 40)
        XCTAssertEqual(synced["at_ms"] as? Int64, 7)
    }

    // ── jobs and passes beside the record ──

    func testABulkJobLeavesTheRecordItFindsAlone() throws {
        // the previous pass, as its worker left it
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        MirrorLog.shared.set("calendar", atMs: 2_000, outcome: .synced(rows: 5))
        write("crawl-1", "done")
        // a bulk job: a new process, so nothing is remembered
        MirrorLog.shared.reset()

        write("bulk-9", "running")
        write("bulk-9", "done")

        let state = try stateFile()
        XCTAssertEqual(state["job_id"] as? String, "bulk-9")
        XCTAssertEqual(state["state"] as? String, "done")
        let record = try record()
        XCTAssertEqual(record["job_id"] as? String, "crawl-1")
        let calendar = try entry("calendar")
        XCTAssertEqual(calendar["synced"] as? Bool, true)
        XCTAssertEqual(calendar["rows"] as? Int, 5)
        XCTAssertEqual(calendar["at_ms"] as? Int64, 2_000)
    }

    func testAStateFileWithNoRecordGainsNoneFromABulkJob() throws {
        write("bulk-1", "done")
        XCTAssertNil(try stateFile()["mirrors"])
    }

    func testANewPassReplacesThePreviousPassRecord() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        MirrorLog.shared.set("calendar", atMs: 2_000, outcome: .synced(rows: 5))
        MirrorLog.shared.set("contacts", atMs: 2_000, outcome: .timedOut)
        write("crawl-1", "done")

        MirrorLog.shared.begin(jobID: "crawl-2", atMs: 9_000)
        write("crawl-2", "running")

        XCTAssertEqual(try record()["job_id"] as? String, "crawl-2")
        for source in MirrorLog.sources {
            XCTAssertEqual(try entry(source)["reason"] as? String, "pending", source)
            XCTAssertEqual(try entry(source)["at_ms"] as? Int64, 9_000, source)
        }
    }
}
