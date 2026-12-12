import XCTest
import SQLite3
@testable import BiteCrawlCore
@testable import bite_helper

/// int-20h904: the crawl worker's Mail pass picks the disk pass when the
/// probe says `ready` and the Apple Events crawl otherwise
/// (`MailCrawler.runMailPass`), and the crawl state says which. The disk
/// runs over fixture databases and `.emlx` files in a temporary HOME (never
/// the real ~/Library/Mail), with Mail not running; the Apple Events crawl
/// is a stand-in runner, and a stand-in app layer fails on any Apple Event.
/// The state file is a scratch file (`statePathOverride`).
final class MailDiskWorkerTests: XCTestCase {
    private var home: URL!
    private var appleEventUses = 0

    private static let t0 = MailDiskFixture.t0
    /// "Now" for the fixture: every dated fixture row is inside the horizon.
    private static let nowMs = (t0 + 1000) * 1000
    private static let day: Int64 = 86_400_000
    private static let backfillKeys = ["backfill_edge_ms", "backfill_complete", "backfill_skip_count",
                                       "backfill_skip_edge_ms", "backfill_gaps"]

    override func setUpWithError() throws {
        home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildiskworker-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: home.appendingPathComponent("data"),
                                                withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = home.appendingPathComponent("data/crawl-state.json")
        resetShared()
        appleEventUses = 0
        AppleEventSeam.onUse = { [unowned self] bundle in
            self.appleEventUses += 1
            throw BridgeError.internalError("Apple Events used for \(bundle)")
        }
    }

    override func tearDownWithError() throws {
        AppleEventSeam.onUse = nil
        XCTAssertEqual(appleEventUses, 0, "an Apple Event was sent")
        MailCrawler.statePathOverride = nil
        resetShared()
        try? FileManager.default.removeItem(at: home)
    }

    private func resetShared() {
        CrawlState.shared.setMailboxFiltered(false)
        CrawlState.shared.setJobWatermark(nil)
        CrawlState.shared.setWatermarkFromCatchUpOnly(false)
        CrawlState.shared.setMailSource(nil)
    }

    // ── helpers ──

    private var snapshot: URL { home.appendingPathComponent("data/\(MailDiskCrawl.snapshotName)") }
    private var staging: URL { home.appendingPathComponent("data/batches", isDirectory: true) }
    private var source: MailDiskReadSource { MailDiskReadSource(home: home.path, mailRunning: { false }) }

    private func state() throws -> [String: Any] {
        let data = try Data(contentsOf: MailCrawler.statePath())
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    private func seed(_ obj: [String: Any]) throws {
        try JSONSerialization.data(withJSONObject: obj).write(to: MailCrawler.statePath())
    }

    /// A state an Apple Events crawl left mid-backfill, with the retry cap
    /// counting and a crossed window: every backfill key there is.
    private func seedAppleEventsBackfill(watermark: Int64, failures: Int = 0) throws {
        try seed([
            "job_id": "crawl-old", "state": "done", "processed": 5, "found": 5, "window": NSNull(),
            "failures": failures, "skipped": 0,
            "mail_completed_at": watermark,
            "backfill_edge_ms": watermark - 100 * Self.day, "backfill_complete": false,
            "backfill_skip_count": 1, "backfill_skip_edge_ms": watermark - 100 * Self.day,
            "backfill_gaps": [["from_ms": watermark - 60 * Self.day, "to_ms": watermark - 50 * Self.day]],
            "mail_source": "apple_events",
        ])
    }

    private func batchFiles() throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: staging.path).filter { $0.hasSuffix(".jsonl") }.sorted()
    }

    /// The real disk pass over the fixture, as the worker runs it, staging
    /// into the scratch data dir; `snapshots` hears what each call was given.
    private func realDisk(jobID: String, seq: SeqCounter, snapshots: Recorder,
                          sink: MailDiskCrawlSink? = nil, pageRows: Int = MailDiskCrawl.pageRows,
                          isCancelled: @escaping () -> Bool = { false },
                          progress: @escaping (Int, Int) -> Void = { _, _ in })
        -> (MailCrawler.MailDiskPassRequest) -> MailDiskCrawlResult {
        { [unowned self] request in
            snapshots.calls += 1
            snapshots.requests.append(request)
            snapshots.watermarks.append(MailDiskSnapshot.load(request.snapshot)?.watermark)
            return MailDiskCrawl.run(source: self.source, nowMs: { Self.nowMs }, snapshot: request.snapshot,
                                     sink: sink ?? .staging(self.staging, jobID: jobID, seq: seq),
                                     pageRows: pageRows, restageAll: request.restageAll,
                                     acceptRemovals: request.acceptRemovals, isCancelled: isCancelled,
                                     progress: progress)
        }
    }

    private final class Recorder {
        var calls = 0
        var watermarks: [MailDiskWatermark?] = []
        var requests: [MailCrawler.MailDiskPassRequest] = []
        var states: [String] = []
    }

    /// A disk runner that returns `result` without reading anything.
    private func stubDisk(_ result: MailDiskCrawlResult, _ rec: Recorder)
        -> (MailCrawler.MailDiskPassRequest) -> MailDiskCrawlResult {
        { request in
            rec.calls += 1
            rec.requests.append(request)
            rec.watermarks.append(MailDiskSnapshot.load(request.snapshot)?.watermark)
            return result
        }
    }

    private func stopped(_ stop: MailDiskCrawlStop, staged: Int = 0) -> MailDiskCrawlResult {
        var r = MailDiskCrawlResult()
        r.stopped = stop
        r.recordsStaged = staged
        r.rowsRead = staged
        return r
    }

    private func pass(jobID: String = "crawl-1", mailboxFilter: String? = nil, forceFull: Bool = false,
                      probe: MailDiskState?, nowMs: Int64 = MailDiskWorkerTests.nowMs, snapshot: URL? = nil,
                      disk: (MailCrawler.MailDiskPassRequest) -> MailDiskCrawlResult, appleEvents: () -> String,
                      rec: Recorder? = nil) -> String {
        MailCrawler.runMailPass(jobID: jobID, mailboxFilter: mailboxFilter, forceFull: forceFull, probe: probe,
                                snapshot: snapshot ?? self.snapshot, nowMs: { nowMs }, disk: disk,
                                appleEvents: appleEvents,
                                progress: { s, _, _ in rec?.states.append(s) })
    }

    private func neverAppleEvents(file: StaticString = #filePath, line: UInt = #line) -> () -> String {
        { XCTFail("the Apple Events crawl ran", file: file, line: line); return "failed" }
    }

    private func neverDisk(file: StaticString = #filePath, line: UInt = #line)
        -> (MailCrawler.MailDiskPassRequest) -> MailDiskCrawlResult {
        { _ in XCTFail("the disk pass ran", file: file, line: line); return MailDiskCrawlResult() }
    }

    /// A stand-in for `runJob` past Mail's access check: the real plan and
    /// its real terminal write, with no mailbox walked. Records the plan's
    /// window kinds and the state it found when it started.
    private func appleEventsCrawl(jobID: String = "crawl-1", nowMs: Int64, calls: Recorder,
                                  plan: @escaping ([MailCrawler.PlannedWindow]) -> Void = { _ in },
                                  seen: @escaping ([String: Any]) -> Void = { _ in }) -> () -> String {
        { [unowned self] in
            calls.calls += 1
            if let s = try? self.state() { seen(s) }
            let started = MailCrawler.startBackfill(jobID: jobID, nowMs: nowMs, forceFull: false, windowDays: 30)
            plan(started.plan)
            var progress = started.progress
            for planned in started.plan {
                MailCrawler.windowEnded(planned, walked: 1, skipped: 0, backfill: &progress, jobID: jobID,
                                        processed: 0, found: 0, label: "w")
            }
            return MailCrawler.jobEnded(jobID: jobID, cancelled: false, processed: 0, found: 0, newSkips: 0,
                                        backfill: progress)
        }
    }

    // ── ac1: ready => the disk pass, no Apple Event ──

    // int-20h904#ac1: with the probe ready the worker's Mail pass reads the fixture database and .emlx
    // files, stages through the staging dir, never runs the Apple Events crawl nor sends an Apple Event,
    // and writes done with mail_source disk, the pass's start as the watermark and no backfill key, even
    // when the state before it held every one of them.
    func testReadyRunsTheDiskPassAndWritesDoneWithNoBackfillKeys() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        try MailDiskFixture.putEmlx(home, mailboxURL: "imap://\(MailDiskFixture.uuidA)/INBOX", rowid: 1,
                                    body: "zebra quokka", subject: "Quarterly Report", from: "a@example.com")
        try seedAppleEventsBackfill(watermark: Self.nowMs - 2 * Self.day)
        let seq = SeqCounter(0)
        let rec = Recorder()

        let terminal = pass(probe: .ready, disk: realDisk(jobID: "crawl-1", seq: seq, snapshots: rec),
                            appleEvents: neverAppleEvents(), rec: rec)

        XCTAssertEqual(terminal, "done")
        XCTAssertEqual(rec.calls, 1)
        XCTAssertEqual(rec.states.last, "done")
        let s = try state()
        XCTAssertEqual(s["state"] as? String, "done")
        XCTAssertEqual(s["mail_source"] as? String, "disk")
        XCTAssertNil(s["mail_source_reason"])
        XCTAssertEqual(s["mail_completed_at"] as? Int64, Self.nowMs, "stamped with the pass's start")
        XCTAssertEqual(s["failures"] as? Int, 0)
        XCTAssertEqual(s["processed"] as? Int, 12, "the live rows of the horizon read")
        XCTAssertEqual(s["found"] as? Int, 11, "the records staged")
        for key in Self.backfillKeys { XCTAssertNil(s[key], "\(key) survived a disk pass") }
        XCTAssertEqual(try batchFiles(), ["crawl-1-0.jsonl"], "the job's batch numbering, from 0")
        XCTAssertEqual(seq.value, 1, "the mirrors go on from the disk pass's numbering")
        XCTAssertEqual(MailDiskSnapshot.load(snapshot)?.watermark,
                       MailDiskWatermark(rowid: 14, dateMs: (Self.t0 + 20) * 1000),
                       "the watermark lives in the snapshot")
        XCTAssertNil(s["mail_disk_rowid"], "the watermark is not copied into the state")

        // a later write of the same job (the post-mirror done) keeps the
        // stamp and copies no backfill key back
        MailCrawler.writeState(jobID: "crawl-1", state: "done", processed: 12, found: 11, window: nil)
        let after = try state()
        XCTAssertEqual(after["mail_completed_at"] as? Int64, Self.nowMs)
        XCTAssertEqual(after["mail_source"] as? String, "disk")
        for key in Self.backfillKeys { XCTAssertNil(after[key], key) }
    }

    // int-20h904#ac1: the window label and the log line name the source by token only.
    func testThePassLabelIsTokensOnly() {
        XCTAssertEqual(MailCrawler.mailPassLabel("disk"), "mail pass: disk")
        XCTAssertEqual(MailCrawler.mailPassLabel("apple_events", reason: "no_access"),
                       "mail pass: apple_events (no_access)")
    }

    // ── ac5: not ready => Apple Events, and the state says so ──

    // int-20h904#ac5: a probe that is not ready runs the Apple Events crawl, never the disk pass, and
    // the state says apple_events with the probe's token, before the crawl starts and after it ends.
    func testAProbeThatIsNotReadyRunsAppleEvents() throws {
        for probe in MailDiskState.allCases where probe != .ready {
            try seed(["state": "done", "mail_completed_at": Self.nowMs - Self.day, "mail_source": "disk"])
            resetShared()
            let calls = Recorder()
            var seen: [String: Any] = [:]
            let terminal = pass(probe: probe, disk: neverDisk(),
                                appleEvents: appleEventsCrawl(nowMs: Self.nowMs, calls: calls, seen: { seen = $0 }))
            XCTAssertEqual(terminal, "done", probe.rawValue)
            XCTAssertEqual(calls.calls, 1, probe.rawValue)
            XCTAssertEqual(seen["mail_source"] as? String, "apple_events", probe.rawValue)
            XCTAssertEqual(seen["mail_source_reason"] as? String, probe.rawValue)
            XCTAssertEqual(seen["window"] as? String, "mail pass: apple_events (\(probe.rawValue))")
            let s = try state()
            XCTAssertEqual(s["mail_source"] as? String, "apple_events", probe.rawValue)
            XCTAssertEqual(s["mail_source_reason"] as? String, probe.rawValue)
        }
    }

    // int-20h904#ac5: a disk pass that stops with a not-ready reason falls back to Apple Events in the
    // same pass, with that reason in the state.
    func testADiskPassThatStopsNotReadyFallsBackInTheSamePass() throws {
        let fallbacks: [MailDiskCrawlStop] = [.noAccess, .notFound, .unknownSchema, .openFailed,
                                              .accountNamesUnavailable, .suspiciousRemoval, .queryError,
                                              .tooManyRows, .snapshotWriteFailed]
        XCTAssertEqual(Set(fallbacks.map(\.token)).union(["write_failed", "cancelled"]),
                       Set(MailDiskCrawlStop.allCases.map(\.token)), "every stop is pinned here")
        for stop in fallbacks {
            try seed(["state": "done", "mail_completed_at": Self.nowMs - Self.day])
            resetShared()
            let disk = Recorder()
            let ae = Recorder()
            var seen: [String: Any] = [:]
            let terminal = pass(probe: .ready, disk: stubDisk(stopped(stop), disk),
                                appleEvents: appleEventsCrawl(nowMs: Self.nowMs, calls: ae, seen: { seen = $0 }))
            XCTAssertEqual(terminal, "done", stop.token)
            XCTAssertEqual(disk.calls, 1, stop.token)
            XCTAssertEqual(ae.calls, 1, stop.token)
            XCTAssertEqual(seen["window"] as? String, "mail pass: apple_events (\(stop.token))")
            let s = try state()
            XCTAssertEqual(s["mail_source"] as? String, "apple_events", stop.token)
            XCTAssertEqual(s["mail_source_reason"] as? String, stop.token)
        }
    }

    // int-20h904#ac5: access removed between two passes: the second runs Apple Events and leaves the
    // first's snapshot as it was; ready again, the disk pass resumes from that snapshot's watermark (no
    // rebuild: nothing unchanged is staged again) and drops the cursor the Apple Events pass wrote.
    func testAccessRemovedThenBackResumesFromTheWatermark() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let disk = Recorder()

        // pass 1: ready, from nothing
        XCTAssertEqual(pass(jobID: "crawl-1", probe: .ready,
                            disk: realDisk(jobID: "crawl-1", seq: SeqCounter(0), snapshots: disk),
                            appleEvents: neverAppleEvents()), "done")
        let first = try state()
        XCTAssertEqual(first["mail_source"] as? String, "disk")
        let stored = try XCTUnwrap(MailDiskSnapshot.load(snapshot)?.watermark)
        let snapshotBytes = try Data(contentsOf: snapshot)
        let firstBatches = try batchFiles()
        XCTAssertFalse(firstBatches.isEmpty)

        // pass 2, a day later: access removed
        resetShared()
        let later = Self.nowMs + Self.day
        let ae = Recorder()
        var plan: [MailCrawler.PlannedWindow] = []
        var seen: [String: Any] = [:]
        XCTAssertEqual(pass(jobID: "crawl-2", probe: .noAccess, nowMs: later, disk: neverDisk(),
                            appleEvents: appleEventsCrawl(jobID: "crawl-2", nowMs: later, calls: ae,
                                                          plan: { plan = $0 }, seen: { seen = $0 })), "done")
        XCTAssertEqual(ae.calls, 1)
        XCTAssertEqual(seen["mail_completed_at"] as? Int64, Self.nowMs, "the disk pass's stamp stays")
        XCTAssertEqual(plan.map(\.kind), ["delta"],
                       "the disk pass covered the horizon: no stale cursor, no backfill")
        let second = try state()
        XCTAssertEqual(second["mail_source"] as? String, "apple_events")
        XCTAssertEqual(second["mail_source_reason"] as? String, "no_access")
        XCTAssertEqual(second["mail_completed_at"] as? Int64, later)
        XCTAssertEqual(second["backfill_complete"] as? Bool, true, "the Apple Events pass wrote its cursor")
        XCTAssertEqual(try Data(contentsOf: snapshot), snapshotBytes, "the first pass's snapshot stays")

        // pass 3: ready again
        resetShared()
        let again = later + Self.day
        XCTAssertEqual(pass(jobID: "crawl-3", probe: .ready, nowMs: again,
                            disk: realDisk(jobID: "crawl-3", seq: SeqCounter(0), snapshots: disk),
                            appleEvents: neverAppleEvents()), "done")
        XCTAssertEqual(disk.calls, 2)
        XCTAssertEqual(disk.watermarks.last ?? nil, stored, "the disk pass got the stored watermark")
        XCTAssertEqual(try batchFiles(), firstBatches, "nothing changed on disk: nothing staged again")
        let third = try state()
        XCTAssertEqual(third["mail_source"] as? String, "disk")
        XCTAssertNil(third["mail_source_reason"])
        XCTAssertEqual(third["mail_completed_at"] as? Int64, again)
        for key in Self.backfillKeys { XCTAssertNil(third[key], "\(key) outlived the disk pass") }
    }

    // int-20h904#ac5: a state with no usable watermark (a first crawl, a wiped or rebuilt index) starts
    // the disk pass from an empty snapshot; a usable watermark keeps the stored one, and --full over it
    // asks for every row again and accepts the removals, still against that snapshot.
    func testNoWatermarkStartsEmptyAndFullKeepsTheSnapshot() throws {
        let kept = MailDiskSnapshot(watermark: MailDiskWatermark(rowid: 7, dateMs: 1000), rows: [:])
        var complete = MailDiskCrawlResult()
        complete.watermark = kept.watermark
        let cases: [(name: String, full: Bool, watermark: Int64?, resumes: Bool)] = [
            ("delta", false, Self.nowMs - Self.day, true),
            ("full", true, Self.nowMs - Self.day, true),
            ("no watermark", false, nil, false),
            ("full, no watermark", true, nil, false),
            ("future watermark", false, Self.nowMs + Self.day, false),
        ]
        for c in cases {
            XCTAssertTrue(kept.write(to: snapshot))
            MailDiskCrawl.setSuspiciousCount(2, snapshot: snapshot)
            var obj: [String: Any] = ["state": "done"]
            if let w = c.watermark { obj["mail_completed_at"] = w }
            try seed(obj)
            resetShared()
            let rec = Recorder()
            XCTAssertEqual(pass(forceFull: c.full, probe: .ready, disk: stubDisk(complete, rec),
                                appleEvents: neverAppleEvents()), "done", c.name)
            XCTAssertEqual(rec.watermarks, [c.resumes ? kept.watermark : nil], c.name)
            XCTAssertEqual(rec.requests.first?.restageAll, c.full && c.resumes, c.name)
            XCTAssertEqual(rec.requests.first?.acceptRemovals, c.full, c.name)
            XCTAssertEqual(MailDiskCrawl.suspiciousCount(snapshot: snapshot), c.resumes ? 2 : 0,
                           "\(c.name): the count goes with the snapshot")
        }
    }

    // ── never the disk: a bulk job, a crawl filtered to one mailbox ──

    // int-20h904#ac1: a crawl filtered to one mailbox and a bulk job never read the disk, and copy
    // mail_source and its reason as the file holds them.
    func testFilteredAndBulkNeverTakeTheDiskPath() throws {
        for (jobID, filter) in [("crawl-1", Optional("INBOX")), ("bulk-1", nil)] {
            try seed(["state": "done", "mail_completed_at": Self.nowMs - Self.day,
                      "mail_source": "apple_events", "mail_source_reason": "no_access"])
            resetShared()
            var ran = 0
            let terminal = pass(jobID: jobID, mailboxFilter: filter, probe: .ready, disk: neverDisk(),
                                appleEvents: {
                                    ran += 1
                                    MailCrawler.writeState(jobID: jobID, state: "done", processed: 1, found: 1,
                                                           window: nil)
                                    return "done"
                                })
            XCTAssertEqual(terminal, "done", jobID)
            XCTAssertEqual(ran, 1, jobID)
            XCTAssertNil(CrawlState.shared.mailSource, jobID)
            let s = try state()
            XCTAssertEqual(s["mail_source"] as? String, "apple_events", jobID)
            XCTAssertEqual(s["mail_source_reason"] as? String, "no_access", jobID)
            XCTAssertEqual(s["mail_completed_at"] as? Int64, Self.nowMs - Self.day, "\(jobID): no stamp")
        }
    }

    // ── a disk pass that ends without finishing ──

    // int-20h904#ac5: a disk pass cancelled after its first page (the real pass's isCancelled check)
    // writes the cancelled state the Apple Events crawl writes: failures as they were, the watermark,
    // the cursor and the snapshot kept, no fallback.
    func testACancelledDiskPassWritesCancelled() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let kept = MailDiskSnapshot(watermark: MailDiskWatermark(rowid: 3, dateMs: 1000), rows: [:])
        XCTAssertTrue(kept.write(to: snapshot))
        let before = try Data(contentsOf: snapshot)
        try seedAppleEventsBackfill(watermark: Self.nowMs - Self.day, failures: 2)
        let rec = Recorder()
        var pages = 0
        let terminal = pass(probe: .ready,
                            disk: realDisk(jobID: "crawl-1", seq: SeqCounter(0), snapshots: Recorder(), pageRows: 2,
                                           isCancelled: { pages >= 1 }, progress: { _, _ in pages += 1 }),
                            appleEvents: neverAppleEvents(), rec: rec)
        XCTAssertEqual(pages, 1, "stopped after the first page")
        XCTAssertEqual(try Data(contentsOf: snapshot), before)
        XCTAssertEqual(terminal, "cancelled")
        XCTAssertEqual(rec.states.last, "cancelled")
        let s = try state()
        XCTAssertEqual(s["state"] as? String, "cancelled")
        XCTAssertEqual(s["failures"] as? Int, 2)
        XCTAssertEqual(s["mail_source"] as? String, "disk")
        XCTAssertEqual(s["mail_completed_at"] as? Int64, Self.nowMs - Self.day)
        XCTAssertEqual(s["backfill_edge_ms"] as? Int64, Self.nowMs - 101 * Self.day)
    }

    // int-20h904#ac5: a disk pass whose batch could not be written after others were staged is a
    // failed crawl, counted, with the reason as a token, the watermark and the cursor kept, no fallback.
    func testAWriteFailedDiskPassIsFailedAndCounted() throws {
        try seedAppleEventsBackfill(watermark: Self.nowMs - Self.day, failures: 1)
        let rec = Recorder()
        let terminal = pass(probe: .ready, disk: stubDisk(stopped(.writeFailed, staged: 50), rec),
                            appleEvents: neverAppleEvents(), rec: rec)
        XCTAssertEqual(terminal, "failed")
        XCTAssertEqual(rec.states.last, "failed")
        let s = try state()
        XCTAssertEqual(s["state"] as? String, "failed")
        XCTAssertEqual(s["failures"] as? Int, 2)
        XCTAssertEqual(s["window"] as? String, "mail pass: disk (write_failed)")
        XCTAssertEqual(s["mail_source"] as? String, "disk")
        XCTAssertEqual(s["mail_completed_at"] as? Int64, Self.nowMs - Self.day)
        XCTAssertEqual(s["backfill_edge_ms"] as? Int64, Self.nowMs - 101 * Self.day)
    }

    // int-20h904#ac5: a disk pass that left rows to the next pass (its row budget) is done with the
    // watermark stamped and the cursor started over at it, so the backfill reads as pending; the next
    // disk pass resumes the snapshot, and an Apple Events pass that takes over walks the whole horizon.
    func testADiskPassWithDeferredRowsLeavesTheBackfillPending() throws {
        try seedAppleEventsBackfill(watermark: Self.nowMs - 3 * Self.day)
        var partial = MailDiskCrawlResult()
        partial.deferred = 10
        let rec = Recorder()
        XCTAssertEqual(pass(probe: .ready, disk: stubDisk(partial, rec), appleEvents: neverAppleEvents()), "done")
        let s = try state()
        XCTAssertEqual(s["state"] as? String, "done")
        XCTAssertEqual(s["mail_source"] as? String, "disk")
        XCTAssertEqual(s["mail_completed_at"] as? Int64, Self.nowMs)
        XCTAssertEqual(s["backfill_edge_ms"] as? Int64, Self.nowMs)
        XCTAssertEqual(s["backfill_complete"] as? Bool, false)
        for key in ["backfill_skip_count", "backfill_skip_edge_ms", "backfill_gaps"] {
            XCTAssertNil(s[key], key)
        }

        resetShared()
        let ae = Recorder()
        var plan: [MailCrawler.PlannedWindow] = []
        XCTAssertEqual(pass(probe: .noAccess, disk: neverDisk(),
                            appleEvents: appleEventsCrawl(nowMs: Self.nowMs, calls: ae, plan: { plan = $0 })),
                       "done")
        XCTAssertEqual(plan.first?.kind, "delta")
        XCTAssertEqual(plan.last?.window.fromMs, MailCrawler.horizonMs(nowMs: Self.nowMs),
                       "the whole horizon, as a first crawl")
    }

    // ── --full, mass removals and the snapshot write (review follow-up) ──

    private final class Collect {
        var batches: [[CrawlRecord]] = []
        var fail = false
        var records: [CrawlRecord] { batches.flatMap { $0 }.filter { $0.removed == nil } }
        var removals: [CrawlRecord] { batches.flatMap { $0 }.filter { $0.removed == true } }
        var sink: MailDiskCrawlSink {
            MailDiskCrawlSink { [unowned self] in
                if self.fail { return false }
                self.batches.append($0)
                return true
            }
        }
    }

    private func edit(_ sql: String) {
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        defer { sqlite3_close_v2(db) }
        MailDiskFixture.exec(db, sql)
    }

    /// `n` live messages in account A's INBOX, ROWIDs 1...n, inside the horizon.
    private func makeBulk(_ n: Int) throws {
        try MailDiskFixture.makeSchema(home)
        try MailDiskFixture.makeAccounts(home)
        edit("""
            INSERT INTO mailboxes (ROWID, url, unread_count) VALUES (1, 'imap://\(MailDiskFixture.uuidA)/INBOX', 0);
            INSERT INTO addresses (ROWID, address, comment) VALUES (1, 'alice@example.com', NULL);
            INSERT INTO subjects (ROWID, subject) VALUES (1, 'Bulk');
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(n))
            INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted)
                SELECT i, 1, 1, \(Self.t0) + i, 1, 0, 0, 0 FROM n;
            """)
    }

    /// A first disk pass through the worker: the snapshot then knows every live row.
    private func firstPass() throws -> Data {
        let collect = Collect()
        XCTAssertEqual(pass(probe: .ready, disk: realDisk(jobID: "crawl-0", seq: SeqCounter(0), snapshots: Recorder(),
                                                          sink: collect.sink),
                            appleEvents: neverAppleEvents()), "done")
        XCTAssertNotNil(try state()["mail_completed_at"] as? Int64, "a usable watermark for the next pass")
        resetShared()
        return try Data(contentsOf: snapshot)
    }

    // int-20h904#ac4: --full over a kept snapshot still finds removals against it and re-stages every
    // live row once: 100 known, 40 deleted => 40 removals and the 60 live rows.
    func testFullStillRemovesAndRestagesEveryLiveRow() throws {
        try makeBulk(100)
        _ = try firstPass()
        edit("UPDATE messages SET deleted = 1 WHERE ROWID <= 40")
        let collect = Collect()
        XCTAssertEqual(pass(forceFull: true, probe: .ready,
                            disk: realDisk(jobID: "crawl-1", seq: SeqCounter(0), snapshots: Recorder(),
                                           sink: collect.sink),
                            appleEvents: neverAppleEvents()), "done")
        XCTAssertEqual(Set(collect.removals.map(\.id)), Set((1...40).map(String.init)))
        XCTAssertEqual(Set(collect.records.map(\.id)), Set((41...100).map(String.init)))
        XCTAssertEqual(collect.records.count, 60, "each live row once")
        XCTAssertEqual(MailDiskSnapshot.load(snapshot)?.rows.count, 60)
    }

    // int-20h904#ac5: a --full that is cancelled or whose batch cannot be written leaves the old
    // snapshot as it was.
    func testAFullThatStopsLeavesTheSnapshot() throws {
        try makeBulk(100)
        let before = try firstPass()
        var pages = 0
        XCTAssertEqual(pass(forceFull: true, probe: .ready,
                            disk: realDisk(jobID: "crawl-1", seq: SeqCounter(0), snapshots: Recorder(),
                                           sink: Collect().sink, pageRows: 10,
                                           isCancelled: { pages >= 1 }, progress: { _, _ in pages += 1 }),
                            appleEvents: neverAppleEvents()), "cancelled")
        XCTAssertEqual(try Data(contentsOf: snapshot), before, "a cancelled --full")

        resetShared()
        let failing = Collect()
        failing.fail = true
        XCTAssertEqual(pass(forceFull: true, probe: .ready,
                            disk: realDisk(jobID: "crawl-2", seq: SeqCounter(0), snapshots: Recorder(),
                                           sink: failing.sink),
                            appleEvents: neverAppleEvents()), "failed")
        XCTAssertEqual(try Data(contentsOf: snapshot), before, "a failed --full")
    }

    // int-20h904#ac4: a mass removal stops the pass (Apple Events for it) at most three passes in a
    // row; the fourth accepts the removals and rewrites the snapshot. A pass that finishes in between
    // starts the count over.
    func testSuspiciousRemovalsAreAcceptedAfterThreeStopsInARow() throws {
        try makeBulk(200)
        _ = try firstPass()
        let ae = Recorder()
        func suspiciousPass(_ expect: String = "done") throws -> Collect {
            resetShared()
            let collect = Collect()
            XCTAssertEqual(pass(probe: .ready,
                                disk: realDisk(jobID: "crawl-n", seq: SeqCounter(0), snapshots: Recorder(),
                                               sink: collect.sink),
                                appleEvents: { ae.calls += 1; return "done" }), expect)
            return collect
        }

        edit("UPDATE messages SET deleted = 1 WHERE ROWID <= 120")
        for n in 1...2 {
            XCTAssertTrue(try suspiciousPass().removals.isEmpty)
            XCTAssertEqual(MailDiskCrawl.suspiciousCount(snapshot: snapshot), n)
            XCTAssertEqual(try state()["mail_source_reason"] as? String, "suspicious_removal")
        }
        XCTAssertEqual(ae.calls, 2)

        // the rows come back: a normal pass, and the count starts over
        edit("UPDATE messages SET deleted = 0")
        XCTAssertTrue(try suspiciousPass().removals.isEmpty)
        XCTAssertEqual(try state()["mail_source"] as? String, "disk")
        XCTAssertEqual(MailDiskCrawl.suspiciousCount(snapshot: snapshot), 0)

        edit("UPDATE messages SET deleted = 1 WHERE ROWID <= 120")
        for n in 1...3 {
            XCTAssertTrue(try suspiciousPass().removals.isEmpty, "stop \(n)")
            XCTAssertEqual(MailDiskCrawl.suspiciousCount(snapshot: snapshot), n)
        }
        XCTAssertEqual(ae.calls, 5)
        let fourth = try suspiciousPass()
        XCTAssertEqual(fourth.removals.count, 120, "the fourth pass accepts them")
        XCTAssertEqual(ae.calls, 5)
        XCTAssertEqual(try state()["mail_source"] as? String, "disk")
        XCTAssertEqual(MailDiskCrawl.suspiciousCount(snapshot: snapshot), 0)
        XCTAssertEqual(MailDiskSnapshot.load(snapshot)?.rows.count, 80)
    }

    // int-20h904#ac4: --full accepts a mass removal at once: a person asked for a rebuild.
    func testFullAcceptsAMassRemovalAtOnce() throws {
        try makeBulk(200)
        _ = try firstPass()
        edit("UPDATE messages SET deleted = 1 WHERE ROWID <= 120")
        let collect = Collect()
        XCTAssertEqual(pass(forceFull: true, probe: .ready,
                            disk: realDisk(jobID: "crawl-1", seq: SeqCounter(0), snapshots: Recorder(),
                                           sink: collect.sink),
                            appleEvents: neverAppleEvents()), "done")
        XCTAssertEqual(collect.removals.count, 120)
        XCTAssertEqual(collect.records.count, 80)
        XCTAssertEqual(MailDiskCrawl.suspiciousCount(snapshot: snapshot), 0)
    }

    // int-20h904#ac4: the real pass stages its new rows, then stops on a mass removal: the Apple Events
    // runner takes the pass, the snapshot's bytes are unchanged, no removal was staged, and nothing the
    // disk staged is staged again by the fallback.
    func testARealSuspiciousStopFallsBackWithNothingRemoved() throws {
        try makeBulk(150)
        let before = try firstPass()
        let batchesBefore = try batchFiles()
        edit("""
            UPDATE messages SET deleted = 1 WHERE ROWID <= 100;
            WITH RECURSIVE n(i) AS (SELECT 151 UNION ALL SELECT i + 1 FROM n WHERE i < 160)
            INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted)
                SELECT i, 1, 1, \(Self.t0) + i, 1, 0, 0, 0 FROM n;
            """)
        let seq = SeqCounter(0)
        var atFallback: [String] = []
        let ae = Recorder()
        XCTAssertEqual(pass(jobID: "crawl-1", probe: .ready,
                            disk: realDisk(jobID: "crawl-1", seq: seq, snapshots: Recorder()),
                            appleEvents: { [unowned self] in
                                ae.calls += 1
                                atFallback = (try? self.batchFiles()) ?? []
                                return "done"
                            }), "done")
        XCTAssertEqual(ae.calls, 1)
        XCTAssertEqual(try Data(contentsOf: snapshot), before, "the snapshot is untouched")
        let staged = try batchFiles().filter { !batchesBefore.contains($0) }
        XCTAssertEqual(staged, ["crawl-1-0.jsonl"], "the ten new rows, one batch")
        XCTAssertEqual(try batchFiles(), atFallback, "the fallback staged nothing again")
        let text = try String(contentsOf: staging.appendingPathComponent("crawl-1-0.jsonl"), encoding: .utf8)
        let ids = text.split(separator: "\n").compactMap {
            (try? JSONSerialization.jsonObject(with: Data($0.utf8))) as? [String: Any]
        }
        XCTAssertEqual(Set(ids.compactMap { $0["id"] as? String }), Set((151...160).map(String.init)))
        XCTAssertTrue(ids.allSatisfy { $0["removed"] == nil }, "no removal staged")
        let s = try state()
        XCTAssertEqual(s["mail_source"] as? String, "apple_events")
        XCTAssertEqual(s["mail_source_reason"] as? String, "suspicious_removal")
    }

    // int-20h904#ac5: every batch staged but the snapshot not written falls back to Apple Events with
    // snapshot_write_failed; a batch that cannot be written still ends the crawl failed.
    func testASnapshotWriteFailureFallsBackAndABatchWriteFailureFails() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let blocker = home.appendingPathComponent("data/blocker")
        try Data("x".utf8).write(to: blocker)
        let unwritable = blocker.appendingPathComponent(MailDiskCrawl.snapshotName)
        let collect = Collect()
        let ae = Recorder()
        XCTAssertEqual(pass(probe: .ready, snapshot: unwritable,
                            disk: realDisk(jobID: "crawl-1", seq: SeqCounter(0), snapshots: Recorder(),
                                           sink: collect.sink),
                            appleEvents: { ae.calls += 1; return "done" }), "done")
        XCTAssertEqual(collect.records.count, 11, "every batch was staged")
        XCTAssertEqual(ae.calls, 1)
        var s = try state()
        XCTAssertEqual(s["mail_source"] as? String, "apple_events")
        XCTAssertEqual(s["mail_source_reason"] as? String, "snapshot_write_failed")
        XCTAssertEqual(s["window"] as? String, "mail pass: apple_events (snapshot_write_failed)")

        resetShared()
        let failing = Collect()
        failing.fail = true
        XCTAssertEqual(pass(probe: .ready,
                            disk: realDisk(jobID: "crawl-2", seq: SeqCounter(0), snapshots: Recorder(),
                                           sink: failing.sink),
                            appleEvents: neverAppleEvents()), "failed")
        s = try state()
        XCTAssertEqual(s["state"] as? String, "failed")
        XCTAssertEqual(s["window"] as? String, "mail pass: disk (write_failed)")
    }

    // int-20h904#ac5: an off switch in the environment keeps the pass on Apple Events.
    func testTheEnvironmentSwitchReadsOffValuesOnly() {
        for off in ["0", "off", "OFF", "false", "No", " 0 "] {
            XCTAssertTrue(MailCrawler.mailDiskDisabledByEnvironment(["BITE_MAIL_DISK": off]), off)
        }
        for on in ["", "1", "on", "true", "yes", "disk"] {
            XCTAssertFalse(MailCrawler.mailDiskDisabledByEnvironment(["BITE_MAIL_DISK": on]), on)
        }
        XCTAssertFalse(MailCrawler.mailDiskDisabledByEnvironment([:]))
    }
}
