import XCTest
@testable import BiteCrawlCore

/// int-6e1r07#ac2: the crawl worker records how each mirror's run in a pass
/// went in crawl-state.json under `mirrors`, so `bite index status` can say
/// which sources are current and, when one is not, why. Seven cases pin the
/// record against a scratch state file and an eighth the entry's shape;
/// none asks a framework for anything.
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

    private func entry(_ source: MirrorSource) throws -> [String: Any] {
        try XCTUnwrap(try record()[source.rawValue] as? [String: Any])
    }

    private func reason(_ source: MirrorSource) throws -> String {
        try XCTUnwrap(try entry(source)["reason"] as? String)
    }

    /// One entry has the same five keys whatever happened, and nothing else
    /// (dec-agt5y6 added `watermark_ms` to the four).
    private func assertEntryKeys(_ entry: [String: Any], file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(Set(entry.keys), ["synced", "reason", "at_ms", "rows", "watermark_ms"], file: file, line: line)
    }

    // ── the entry ──

    func testEveryOutcomeHasItsOwnReason() {
        func entry(_ outcome: MirrorOutcome) -> [String: Any] {
            MirrorLog.entry(atMs: 7, outcome: outcome)
        }
        for outcome in [MirrorOutcome.pending, .denied, .timedOut, .writeFailed, .readFailed, .appNotRunning,
                        .fullDiskAccess] {
            let made = entry(outcome)
            assertEntryKeys(made)
            XCTAssertEqual(made["synced"] as? Bool, false)
            XCTAssertTrue(made["rows"] is NSNull, "\(outcome)")
            XCTAssertEqual(made["at_ms"] as? Int64, 7)
            XCTAssertTrue(made["watermark_ms"] is NSNull, "\(outcome)")
        }
        XCTAssertEqual(entry(.pending)["reason"] as? String, "pending")
        XCTAssertEqual(entry(.denied)["reason"] as? String, "needs_permission")
        XCTAssertEqual(entry(.timedOut)["reason"] as? String, "timeout")
        XCTAssertEqual(entry(.writeFailed)["reason"] as? String, "write_failed")
        XCTAssertEqual(entry(.readFailed)["reason"] as? String, "read_failed")
        XCTAssertEqual(entry(.appNotRunning)["reason"] as? String, "app_not_running")
        XCTAssertEqual(entry(.fullDiskAccess)["reason"] as? String, "full_disk_access")
        // the watermark is whatever the log hands the entry
        XCTAssertEqual(MirrorLog.entry(atMs: 7, outcome: .readFailed, watermarkMs: 5)["watermark_ms"] as? Int64, 5)

        let synced = entry(.synced(rows: 40))
        assertEntryKeys(synced)
        XCTAssertEqual(synced["synced"] as? Bool, true)
        XCTAssertTrue(synced["reason"] is NSNull)
        XCTAssertEqual(synced["rows"] as? Int, 40)
        XCTAssertEqual(synced["at_ms"] as? Int64, 7)
    }

    // ── a pass begins ──

    func testAPassBeginsWithEveryMirrorPending() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        write("crawl-1", "running")

        let record = try record()
        XCTAssertEqual(record["job_id"] as? String, "crawl-1")
        let sources = Set(record.keys).subtracting(["job_id"])
        XCTAssertEqual(sources, ["calendar", "reminders", "contacts", "notes", "messages"])
        XCTAssertEqual(MirrorLog.sources, [.calendar, .reminders, .contacts, .notes, .messages])
        for source in MirrorLog.sources {
            let entry = try entry(source)
            if source == .messages {
                // Messages alone carries its ROWID cursor beside the five keys
                XCTAssertEqual(Set(entry.keys), ["synced", "reason", "at_ms", "rows", "watermark_ms", "cursor"])
                XCTAssertTrue(entry["cursor"] is NSNull, "no page staged yet")
            } else {
                assertEntryKeys(entry)
            }
            XCTAssertEqual(entry["synced"] as? Bool, false, "\(source)")
            XCTAssertEqual(entry["reason"] as? String, "pending", "\(source)")
            XCTAssertEqual(entry["at_ms"] as? Int64, 1_000, "\(source)")
            XCTAssertTrue(entry["rows"] is NSNull, "\(source)")
            XCTAssertTrue(entry["watermark_ms"] is NSNull, "\(source): no pass synced yet")
        }
    }

    // ── the record through a pass ──

    func testAMirrorOverwritesOnlyItsOwnEntryAndEveryWriteCarriesTheRecord() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        write("crawl-1", "running")
        MirrorLog.shared.set(.calendar, atMs: 2_000, outcome: .synced(rows: 12))
        // a later write (the next mirror's heartbeat or the terminal
        // write): carries it
        write("crawl-1", "running")

        var calendar = try entry(.calendar)
        assertEntryKeys(calendar)
        XCTAssertEqual(calendar["synced"] as? Bool, true)
        XCTAssertTrue(calendar["reason"] is NSNull)
        XCTAssertEqual(calendar["at_ms"] as? Int64, 2_000)
        XCTAssertEqual(calendar["rows"] as? Int, 12)
        // the mirrors that have not run are still pending
        XCTAssertEqual(try reason(.reminders), "pending")
        XCTAssertEqual(try reason(.contacts), "pending")

        MirrorLog.shared.set(.reminders, atMs: 3_000, outcome: .denied)
        write("crawl-1", "done")

        let reminders = try entry(.reminders)
        XCTAssertEqual(reminders["synced"] as? Bool, false)
        XCTAssertEqual(reminders["reason"] as? String, "needs_permission")
        XCTAssertEqual(reminders["at_ms"] as? Int64, 3_000)
        XCTAssertTrue(reminders["rows"] is NSNull)
        // the terminal write carries the whole record, untouched elsewhere
        calendar = try entry(.calendar)
        XCTAssertEqual(calendar["rows"] as? Int, 12)
        XCTAssertEqual(try reason(.contacts), "pending")
        XCTAssertEqual(try stateFile()["state"] as? String, "done")
    }

    func testAMirrorThatReportsBeforeAnyPassGetsARecordOfItsOwn() throws {
        // The worker never lets this happen (a crawl pass begins before
        // any mirror runs), and it must not graft an entry onto the record
        // of another pass, even one the state file holds.
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        MirrorLog.shared.set(.calendar, atMs: 2_000, outcome: .synced(rows: 5))
        write("crawl-1", "done")
        MirrorLog.shared.reset()

        MirrorLog.shared.set(.contacts, atMs: 5_000, outcome: .readFailed)
        write("bulk-2", "running")

        let record = try record()
        XCTAssertTrue(record["job_id"] is NSNull)
        XCTAssertEqual(try reason(.contacts), "read_failed")
        XCTAssertEqual(try reason(.calendar), "pending")
        XCTAssertEqual(try reason(.reminders), "pending")
        XCTAssertTrue(try entry(.calendar)["rows"] is NSNull)
    }

    // ── jobs and passes beside the record ──

    func testABulkJobLeavesTheRecordItFindsAlone() throws {
        // the previous pass, as its worker left it
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        MirrorLog.shared.set(.calendar, atMs: 2_000, outcome: .synced(rows: 5))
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
        let calendar = try entry(.calendar)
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
        MirrorLog.shared.set(.calendar, atMs: 2_000, outcome: .synced(rows: 5))
        MirrorLog.shared.set(.contacts, atMs: 2_000, outcome: .timedOut)
        write("crawl-1", "done")

        MirrorLog.shared.begin(jobID: "crawl-2", atMs: 9_000)
        write("crawl-2", "running")

        XCTAssertEqual(try record()["job_id"] as? String, "crawl-2")
        for source in MirrorLog.sources {
            XCTAssertEqual(try reason(source), "pending", "\(source)")
            XCTAssertEqual(try entry(source)["at_ms"] as? Int64, 9_000, "\(source)")
        }
        // dec-agt5y6: the calendar synced in the pass that began at 1 000,
        // and its pending entry keeps that; the others never synced
        XCTAssertEqual(try entry(.calendar)["watermark_ms"] as? Int64, 1_000)
        XCTAssertTrue(try entry(.contacts)["watermark_ms"] is NSNull)
    }

    // ── the glue around a mirror ──

    /// How a run ended decides what the worker writes and whether the job
    /// goes on, and the state file says it at once.
    func testTheRunAroundAMirrorRecordsItsOutcomeAndWritesItAtOnce() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        write("crawl-1", "running")
        let progress: (String, Int, Int) -> Void = { state, processed, found in
            MailCrawler.writeState(jobID: "crawl-1", state: state, processed: processed, found: found, window: nil)
        }

        // a batch that could not be written fails the job
        XCTAssertFalse(Mirrors.run(.calendar, deadline: 5, progress: progress, body: { .writeFailed }))
        XCTAssertEqual(try reason(.calendar), "write_failed")
        XCTAssertEqual(try stateFile()["state"] as? String, "running")

        // refused access: skipped, and the job goes on
        XCTAssertTrue(Mirrors.run(.reminders, deadline: 5, progress: progress, body: { .denied }))
        XCTAssertEqual(try reason(.reminders), "needs_permission")
        XCTAssertEqual(try stateFile()["state"] as? String, "running")
        XCTAssertEqual(try stateFile()["failures"] as? Int, 0)

        // a read that failed: skipped, and not passed off as an empty one
        XCTAssertTrue(Mirrors.run(.contacts, deadline: 5, progress: progress, body: { .readFailed }))
        XCTAssertEqual(try reason(.contacts), "read_failed")

        // read and staged: its rows in the record, and the heartbeat's count
        XCTAssertTrue(Mirrors.run(.calendar, deadline: 5, progress: progress, body: { .synced(rows: 12) }))
        let calendar = try entry(.calendar)
        XCTAssertEqual(calendar["synced"] as? Bool, true)
        XCTAssertEqual(calendar["rows"] as? Int, 12)
        XCTAssertEqual(try stateFile()["found"] as? Int, 12)

        // a run that outlives its deadline: timed out, and the job goes on
        XCTAssertTrue(Mirrors.run(.calendar, deadline: 0, progress: progress, body: {
            Thread.sleep(forTimeInterval: 0.2)
            return .synced(rows: 99)
        }))
        XCTAssertEqual(try reason(.calendar), "timeout")
        XCTAssertTrue(try entry(.calendar)["rows"] is NSNull)
        XCTAssertEqual(try stateFile()["state"] as? String, "mirror_skipped:calendar")
        // the run's late answer changes nothing, in memory or in the file
        Thread.sleep(forTimeInterval: 0.4)
        write("crawl-1", "running")
        XCTAssertEqual(try reason(.calendar), "timeout")
        XCTAssertTrue(try entry(.calendar)["rows"] is NSNull)
    }
}
