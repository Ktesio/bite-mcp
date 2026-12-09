import XCTest
@testable import BiteCrawlCore

// The Mail backfill cursor (dec-0s3jhm): `backfill_edge_ms` and
// `backfill_complete` in crawl-state.json, the plan that resumes from them,
// and the window bookkeeping that moves them. Pure pins plus state-file
// pins against a scratch file; no Mail interaction.
final class BackfillTests: XCTestCase {
    private let day: Int64 = 86_400_000
    private let now: Int64 = 1_800_000_000_000
    private var horizon: Int64 { now - 365 * day }
    private var scratch: URL!

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-backfill-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = scratch.appendingPathComponent("crawl-state.json")
        CrawlState.shared.setMailboxFiltered(false)
        CrawlState.shared.setJobWatermark(nil)
        CrawlState.shared.setWatermarkFromCatchUpOnly(false)
    }

    override func tearDownWithError() throws {
        MailCrawler.statePathOverride = nil
        CrawlState.shared.setMailboxFiltered(false)
        CrawlState.shared.setJobWatermark(nil)
        CrawlState.shared.setWatermarkFromCatchUpOnly(false)
        try FileManager.default.removeItem(at: scratch)
    }

    private func plan(at nowMs: Int64? = nil, watermark: Int64?, edge: Int64? = nil, complete: Bool = false,
                      forceFull: Bool = false) -> [MailCrawler.PlannedWindow] {
        MailCrawler.crawlPlan(nowMs: nowMs ?? now, lastCompletedAtMs: watermark, forceFull: forceFull,
                              windowDays: 30, backfillEdgeMs: edge, backfillComplete: complete)
    }

    /// Each window's `toMs` is the previous window's `fromMs`, and the last
    /// one ends at the horizon of `nowMs`.
    private func assertContiguousToHorizon(_ p: [MailCrawler.PlannedWindow], nowMs: Int64? = nil,
                                           file: StaticString = #filePath, line: UInt = #line) {
        for i in 1..<p.count {
            XCTAssertEqual(p[i].window.toMs, p[i - 1].window.fromMs, "window \(i)", file: file, line: line)
        }
        XCTAssertEqual(p.last?.window.fromMs, (nowMs ?? now) - 365 * day, file: file, line: line)
    }

    private func state() throws -> [String: Any] {
        let data = try Data(contentsOf: MailCrawler.statePath())
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    private func seed(_ obj: [String: Any]) throws {
        let data = try JSONSerialization.data(withJSONObject: obj)
        try data.write(to: MailCrawler.statePath())
    }

    // ── the plan, as a table (int-gmrvvh#ac6) ──

    /// int-gmrvvh#ac6: no state at all plans the whole schedule: the lead
    /// window, then 34 backfill windows down to the 365-day horizon.
    func testPlanWithNoStateIsTheFullSchedule() {
        let p = plan(watermark: nil)
        XCTAssertEqual(p.count, 35)
        XCTAssertEqual(p[0].kind, "lead")
        XCTAssertEqual(p[0].window.fromMs, now - 30 * day)
        XCTAssertEqual(p[0].window.toMs, now)
        XCTAssertTrue(p.dropFirst().allSatisfy { $0.kind == "backfill" })
        assertContiguousToHorizon(p)
    }

    /// int-gmrvvh#ac6: a fresh watermark with no cursor (a worker that
    /// predates it, whose only `done` ended a whole plan) is a complete
    /// backfill: the delta alone, as before.
    func testPlanWithAWatermarkOnlyIsTheDelta() {
        let p = plan(watermark: now - 3 * day)
        XCTAssertEqual(p.count, 1)
        XCTAssertEqual(p[0].kind, "delta")
        XCTAssertEqual(p[0].window.fromMs, now - 5 * day)
        XCTAssertEqual(p[0].window.toMs, now)
    }

    /// int-gmrvvh#ac6: an edge partway resumes: the delta since the
    /// watermark first, then the backfill windows from the edge down to the
    /// horizon, with no `--full`.
    func testPlanWithAnEdgePartwayResumesFromTheEdge() {
        let edge = now - 200 * day
        let p = plan(watermark: now - day, edge: edge)
        XCTAssertEqual(p[0].kind, "delta")
        XCTAssertEqual(p[0].window.fromMs, now - 3 * day)
        XCTAssertEqual(p[1].kind, "backfill")
        XCTAssertEqual(p[1].window.toMs, edge)
        XCTAssertEqual(p[1].window.fromMs, edge - 10 * day)
        // 165 days to go: 17 windows, the last one 5 days wide
        XCTAssertEqual(p.count, 1 + 17)
        assertContiguousToHorizon(Array(p.dropFirst()))
        XCTAssertEqual(p.last!.window.toMs - p.last!.window.fromMs, 5 * day)
    }

    /// int-gmrvvh#ac6: a complete backfill plans the delta only.
    func testPlanWithACompleteBackfillIsTheDeltaOnly() {
        let p = plan(watermark: now - day, edge: horizon - 4 * day, complete: true)
        XCTAssertEqual(p.map(\.kind), ["delta"])
        // the flag wins even when the edge in the file looks short of it
        let flagged = plan(watermark: now - day, edge: now - 100 * day, complete: true)
        XCTAssertEqual(flagged.map(\.kind), ["delta"])
    }

    /// int-gmrvvh#ac6: `forceFull` ignores the watermark and the cursor.
    func testPlanWithForceFullIgnoresWatermarkAndEdge() {
        let p = plan(watermark: now - day, edge: now - 200 * day, forceFull: true)
        XCTAssertEqual(p.count, 35)
        XCTAssertEqual(p[0].kind, "lead")
        assertContiguousToHorizon(p)
        let done = plan(watermark: now - day, edge: horizon, complete: true, forceFull: true)
        XCTAssertEqual(done.count, 35)
    }

    /// int-gmrvvh#ac6: no watermark (a wiped or rebuilt index) starts over
    /// whatever edge the file holds: the index may be empty.
    func testPlanWithAnEdgeButNoWatermarkStartsOver() {
        XCTAssertEqual(plan(watermark: nil, edge: now - 200 * day).count, 35)
        // a watermark in the future (clock skew) is no watermark
        XCTAssertEqual(plan(watermark: now + 60_000, edge: now - 200 * day).count, 35)
    }

    /// int-gmrvvh#ac6: a watermark older than the delta's max age makes the
    /// catch-up a lead window (30 days, or back to the watermark less the
    /// overlap when that is older, so no hole is left between them), and the
    /// backfill still resumes from the edge.
    func testPlanWithAStaleWatermarkAndAnEdge() {
        let tenDays = plan(watermark: now - 10 * day, edge: now - 100 * day)
        XCTAssertEqual(tenDays[0].kind, "lead")
        XCTAssertEqual(tenDays[0].window.fromMs, now - 30 * day)
        XCTAssertEqual(tenDays[1].window.toMs, now - 100 * day)
        assertContiguousToHorizon(Array(tenDays.dropFirst()))

        let fortyDays = plan(watermark: now - 40 * day, edge: now - 100 * day)
        XCTAssertEqual(fortyDays[0].kind, "lead")
        XCTAssertEqual(fortyDays[0].window.fromMs, now - 42 * day)
        XCTAssertEqual(fortyDays[1].window.toMs, now - 100 * day)

        // an edge more recent than the lead's bottom: the backfill starts at
        // the bottom, never leaving a gap under the catch-up
        let shallow = plan(watermark: now - 10 * day, edge: now - 5 * day)
        XCTAssertEqual(shallow[1].window.toMs, shallow[0].window.fromMs)
        assertContiguousToHorizon(shallow)
    }

    /// int-gmrvvh#ac6: the edge against the horizon's bounds.
    func testPlanWithTheEdgeAtOrPastTheHorizonBounds() {
        // past the horizon (it moved on since): nothing left to backfill
        XCTAssertEqual(plan(watermark: now - day, edge: horizon - 4 * day).map(\.kind), ["delta"])
        XCTAssertEqual(plan(watermark: now - day, edge: horizon).map(\.kind), ["delta"])
        // inside the last window: one window down to the horizon
        let sliver = plan(watermark: now - day, edge: horizon + 3 * day)
        XCTAssertEqual(sliver.count, 2)
        XCTAssertEqual(sliver[1].window.fromMs, horizon)
        XCTAssertEqual(sliver[1].window.toMs, horizon + 3 * day)
        // an edge in the future (an edited file): the backfill starts under
        // the delta, so nothing is skipped
        let ahead = plan(watermark: now - day, edge: now + day)
        XCTAssertEqual(ahead[1].window.toMs, ahead[0].window.fromMs)
        assertContiguousToHorizon(ahead)
    }

    /// int-gmrvvh#ac6: the cursor a crawl starts from matches its plan.
    func testBackfillStart() {
        let none = MailCrawler.BackfillCursor(edgeMs: nil, complete: false)
        let partway = MailCrawler.BackfillCursor(edgeMs: now - 200 * day, complete: false)
        let reset = MailCrawler.BackfillCursor(edgeMs: now, complete: false)
        XCTAssertEqual(MailCrawler.backfillStart(nowMs: now, lastCompletedAtMs: nil, forceFull: false,
                                                 existing: partway), reset)
        XCTAssertEqual(MailCrawler.backfillStart(nowMs: now, lastCompletedAtMs: now - day, forceFull: true,
                                                 existing: partway), reset)
        XCTAssertEqual(MailCrawler.backfillStart(nowMs: now, lastCompletedAtMs: now - day, forceFull: false,
                                                 existing: partway), partway)
        XCTAssertEqual(MailCrawler.backfillStart(nowMs: now, lastCompletedAtMs: now - day, forceFull: false,
                                                 existing: none),
                       MailCrawler.BackfillCursor(edgeMs: nil, complete: true))
    }

    // ── the state file's keys across writes ──

    func testARunningWritePreservesTheCursor() throws {
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": now - 200 * day,
                  "backfill_complete": false])
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 1, found: 1, window: "x")
        XCTAssertEqual(MailCrawler.existingBackfillCursor(),
                       MailCrawler.BackfillCursor(edgeMs: now - 200 * day, complete: false))
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now - day)
        // and so do a failed, a cancelled and a bulk write
        MailCrawler.writeState(jobID: "crawl-1", state: "failed", processed: 1, found: 1, window: "boom",
                               failures: 1)
        MailCrawler.writeState(jobID: "bulk-2", state: "done", processed: 3, found: 0, window: nil,
                               watermarkMs: now, backfill: .init(edgeMs: now, complete: false))
        XCTAssertEqual(MailCrawler.existingBackfillCursor(),
                       MailCrawler.BackfillCursor(edgeMs: now - 200 * day, complete: false))
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now - day)
        let obj = try state()
        XCTAssertEqual(obj["backfill_edge_ms"] as? Int64, now - 200 * day)
        XCTAssertEqual(obj["backfill_complete"] as? Bool, false)
    }

    func testAWindowCompletionAdvancesTheCursor() throws {
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": now - 200 * day])
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 1, found: 1, window: nil,
                               backfill: .init(edgeMs: now - 210 * day, complete: false))
        XCTAssertEqual(MailCrawler.existingBackfillCursor().edgeMs, now - 210 * day)
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 1, found: 1, window: nil,
                               backfill: .init(edgeMs: horizon, complete: true))
        let obj = try state()
        XCTAssertEqual(obj["backfill_edge_ms"] as? Int64, horizon)
        XCTAssertEqual(obj["backfill_complete"] as? Bool, true)
    }

    func testForceFullResetsTheCursor() throws {
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": horizon, "backfill_complete": true])
        let start = MailCrawler.backfillStart(nowMs: now, lastCompletedAtMs: now - day, forceFull: true,
                                              existing: MailCrawler.existingBackfillCursor())
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 0, found: 0, window: nil,
                               backfill: start)
        let obj = try state()
        XCTAssertEqual(obj["backfill_edge_ms"] as? Int64, now)
        XCTAssertEqual(obj["backfill_complete"] as? Bool, false)
    }

    func testAMailboxFilteredCrawlMovesNeitherKey() throws {
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": now - 200 * day])
        CrawlState.shared.setMailboxFiltered(true)
        MailCrawler.writeState(jobID: "crawl-1", state: "done", processed: 1, found: 1, window: nil,
                               watermarkMs: now, backfill: .init(edgeMs: horizon, complete: true))
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now - day)
        XCTAssertEqual(MailCrawler.existingBackfillCursor(),
                       MailCrawler.BackfillCursor(edgeMs: now - 200 * day, complete: false))
    }

    func testALaterDoneKeepsTheWatermarkTheJobStamped() throws {
        let stamp = now - 5 * 3_600_000
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 0, found: 0, window: nil,
                               watermarkMs: stamp)
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), stamp)
        // the post-mirror done of main.swift gives no stamp
        MailCrawler.writeState(jobID: "crawl-1", state: "done", processed: 0, found: 0, window: nil)
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), stamp)
    }

    // ── a run of crawls through the window bookkeeping ──

    /// How one window ended: every mailbox walked, one of them skipped, no
    /// mailbox to walk at all, or a transport error.
    private enum Outcome { case complete, skipped, empty, failed }

    /// One crawl over the state file through the steps `runJob` itself calls
    /// (`startBackfill`, `windowEnded`, `jobFailed`, `jobEnded`), then the
    /// post-mirror `done` of main.swift (a write with no stamp). What `runJob`
    /// does that this leaves out is listing the targets, walking each mailbox
    /// and counting a window's walked and skipped mailboxes: `outcome` gives
    /// those counts.
    @discardableResult
    private func crawl(at nowMs: Int64, forceFull: Bool = false,
                       _ outcome: (Int, MailCrawler.PlannedWindow) -> Outcome) -> [MailCrawler.PlannedWindow] {
        let job = "crawl-\(nowMs)"
        let started = MailCrawler.startBackfill(jobID: job, nowMs: nowMs, forceFull: forceFull, windowDays: 30)
        var progress = started.progress
        for (i, w) in started.plan.enumerated() {
            let counts: (walked: Int, skipped: Int)
            switch outcome(i, w) {
            case .failed:
                MailCrawler.jobFailed(jobID: job, processed: 0, found: 0, error: "transport", newSkips: 0)
                return started.plan
            case .complete: counts = (3, 0)
            case .skipped: counts = (2, 1)
            case .empty: counts = (0, 0)
            }
            MailCrawler.windowEnded(w, walked: counts.walked, skipped: counts.skipped, backfill: &progress,
                                    jobID: job, processed: 0, found: 0, label: "w\(i)")
        }
        XCTAssertEqual(MailCrawler.jobEnded(jobID: job, cancelled: false, processed: 0, found: 0, newSkips: 0,
                                            backfill: progress), "done")
        MailCrawler.writeState(jobID: job, state: "done", processed: 0, found: 0, window: nil)
        return started.plan
    }

    /// int-gmrvvh#ac6: a crawl that fails in window 21 (index 20; windows
    /// 0 to 19 completed) leaves the watermark stamped at the lead and the
    /// edge at the bottom of window index 19; the next crawl plans the delta
    /// and resumes at the failed window, and finishing it marks the backfill
    /// complete, after which only deltas are planned. No `--full` anywhere.
    func testAFailureInWindow20LeavesEdgeAndWatermarkAndTheNextCrawlResumes() throws {
        let first = crawl(at: now) { i, _ in i == 20 ? .failed : .complete }
        XCTAssertEqual(first.count, 35)
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now)
        XCTAssertEqual(MailCrawler.existingBackfillCursor(),
                       MailCrawler.BackfillCursor(edgeMs: first[19].window.fromMs, complete: false))
        XCTAssertEqual(try state()["state"] as? String, "failed")

        let later = now + 3_600_000
        let next = MailCrawler.crawlPlan(nowMs: later, lastCompletedAtMs: MailCrawler.existingMailCompletedAtMs(),
                                         forceFull: false, windowDays: 30,
                                         backfillEdgeMs: MailCrawler.existingBackfillCursor().edgeMs,
                                         backfillComplete: MailCrawler.existingBackfillCursor().complete)
        XCTAssertEqual(next[0].kind, "delta")
        XCTAssertEqual(next[1].window.toMs, first[20].window.toMs)
        XCTAssertEqual(next[1].window.fromMs, first[20].window.fromMs)
        // windows 0 to 19 are not walked again
        XCTAssertEqual(next.count, 1 + (35 - 20))

        crawl(at: later) { _, _ in .complete }
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), later)
        let cursor = MailCrawler.existingBackfillCursor()
        XCTAssertTrue(cursor.complete)
        XCTAssertEqual(cursor.edgeMs, later - 365 * day)
        XCTAssertEqual(try state()["backfill_complete"] as? Bool, true)

        let after = crawl(at: later + day) { _, _ in .complete }
        XCTAssertEqual(after.map(\.kind), ["delta"])
    }

    /// int-gmrvvh#ac6: a mailbox skipped in a window leaves that window's
    /// edge uncrossed: the windows after it complete in this crawl but the
    /// edge stays, the crawl still ends `done` with the watermark, and the
    /// next crawl resumes at the skipped window.
    func testASkippedMailboxKeepsItsWindowUncrossed() throws {
        let first = crawl(at: now) { i, _ in i == 7 ? .skipped : .complete }
        XCTAssertEqual(try state()["state"] as? String, "done")
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now)
        XCTAssertEqual(MailCrawler.existingBackfillCursor(),
                       MailCrawler.BackfillCursor(edgeMs: first[7].window.toMs, complete: false))

        let next = crawl(at: now + day) { _, _ in .complete }
        XCTAssertEqual(next[0].kind, "delta")
        XCTAssertEqual(next[1].window.toMs, first[7].window.toMs)
        XCTAssertTrue(MailCrawler.existingBackfillCursor().complete)
    }

    /// int-gmrvvh#ac6: a skipped mailbox in the lead window of a first crawl:
    /// the crawl ends `done` but stamps no watermark (there was none, and
    /// the post-mirror `done` takes no clock either), the edge never leaves
    /// `now`, and the next crawl is a whole first crawl again.
    func testASkippedLeadWindowWithNoWatermarkStampsNone() throws {
        crawl(at: now) { i, _ in i == 0 ? .skipped : .complete }
        XCTAssertEqual(try state()["state"] as? String, "done")
        XCTAssertNil(MailCrawler.existingMailCompletedAtMs())
        XCTAssertEqual(MailCrawler.existingBackfillCursor(nowMs: now),
                       MailCrawler.BackfillCursor(edgeMs: now, complete: false))
        let next = crawl(at: now + day) { _, _ in .complete }
        XCTAssertEqual(next.count, 35)
        XCTAssertEqual(next[0].kind, "lead")
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now + day)
        XCTAssertTrue(MailCrawler.existingBackfillCursor().complete)
    }

    /// S2 (review): a skipped mailbox in the delta keeps the watermark the
    /// file held, through the terminal and the post-mirror `done`, so the
    /// next crawl's delta starts from it and reaches the skipped mailbox's
    /// mail since; the backfill windows under the edge still move it (they
    /// are contiguous with what the old watermark covers).
    func testASkippedMailboxInTheDeltaKeepsTheWatermark() throws {
        let earned = now - 3 * day
        let edge = now - 200 * day
        try seed(["mail_completed_at": earned, "backfill_edge_ms": edge, "backfill_complete": false])
        let first = crawl(at: now) { i, _ in i == 0 ? .skipped : .complete }
        XCTAssertEqual(first[0].kind, "delta")
        XCTAssertEqual(try state()["state"] as? String, "done")
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), earned)
        XCTAssertTrue(MailCrawler.existingBackfillCursor().complete)

        let later = now + 3_600_000
        let next = crawl(at: later) { _, _ in .complete }
        XCTAssertEqual(next.map(\.kind), ["delta"])
        XCTAssertEqual(next[0].window.fromMs, earned - 2 * day)
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), later)
    }

    /// S2 (review): a skipped mailbox in a stale watermark's lead window
    /// keeps that watermark, and the lead's span stays uncrossed: the next
    /// crawl's lead reaches back to it again.
    func testASkippedMailboxInAStaleLeadKeepsTheWatermark() throws {
        let earned = now - 40 * day
        try seed(["mail_completed_at": earned, "backfill_edge_ms": horizon, "backfill_complete": true])
        crawl(at: now) { _, _ in .skipped }
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), earned)
        let next = crawl(at: now + day) { _, _ in .complete }
        XCTAssertEqual(next.map(\.kind), ["lead"])
        XCTAssertEqual(next[0].window.fromMs, earned - 2 * day)
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now + day)
    }

    /// S1 (review): a crawl that walked no mailbox (none listed, or a
    /// `--mailbox` filter that matched none) ends `done` but marks nothing
    /// covered: the watermark and the edge stay, and the backfill is not
    /// complete. Before, every window of such a crawl counted as complete.
    func testACrawlThatWalkedNoMailboxMarksNothingCovered() throws {
        crawl(at: now) { _, _ in .empty }
        XCTAssertEqual(try state()["state"] as? String, "done")
        XCTAssertNil(MailCrawler.existingMailCompletedAtMs())
        XCTAssertFalse(MailCrawler.existingBackfillCursor().complete)
        XCTAssertNotEqual(try state()["backfill_complete"] as? Bool, true)

        let earned = now - 3 * day
        let edge = now - 200 * day
        try seed(["mail_completed_at": earned, "backfill_edge_ms": edge, "backfill_complete": false])
        crawl(at: now) { _, _ in .empty }
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), earned)
        XCTAssertEqual(MailCrawler.existingBackfillCursor(),
                       MailCrawler.BackfillCursor(edgeMs: edge, complete: false))
    }

    func testBackfillProgressNeedsAWalkedMailboxAndNoSkip() {
        let delta = MailCrawler.PlannedWindow(window: CrawlWindow(fromMs: now - 3 * day, toMs: now), kind: "delta")
        var progress = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: now, complete: false))
        XCTAssertFalse(progress.windowEnded(delta, walked: 0, skipped: 0))
        XCTAssertFalse(progress.windowEnded(delta, walked: 4, skipped: 1))
        XCTAssertNil(progress.watermarkMs)
        XCTAssertEqual(progress.cursor.edgeMs, now)
        XCTAssertTrue(progress.windowEnded(delta, walked: 1, skipped: 0))
        XCTAssertEqual(progress.watermarkMs, now)
        XCTAssertEqual(progress.cursor.edgeMs, now - 3 * day)
    }

    // ── an unreadable edge (S7, review) ──

    private func cursor(fromJSON json: String) throws -> MailCrawler.BackfillCursor {
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
        return MailCrawler.backfillCursor(in: obj, nowMs: now)
    }

    /// The cursor reader as a table: an absent key is the legacy state (no
    /// edge), a valid one is read with `backfill_complete` only as a JSON
    /// `true`, and a key present but not a non-negative integer restarts the
    /// cursor at `now`, not complete whatever the flag says (Rust's `as_u64`
    /// reads such a key as pending).
    func testTheCursorReaderTable() throws {
        let restart = MailCrawler.BackfillCursor(edgeMs: now, complete: false)
        let rows: [(String, MailCrawler.BackfillCursor)] = [
            ("{}", .init(edgeMs: nil, complete: false)),
            ("{\"backfill_complete\": true}", .init(edgeMs: nil, complete: false)),
            ("{\"backfill_edge_ms\": 5}", .init(edgeMs: 5, complete: false)),
            ("{\"backfill_edge_ms\": 0, \"backfill_complete\": true}", .init(edgeMs: 0, complete: true)),
            ("{\"backfill_edge_ms\": 5, \"backfill_complete\": 1}", .init(edgeMs: 5, complete: false)),
            ("{\"backfill_edge_ms\": 5, \"backfill_complete\": \"true\"}", .init(edgeMs: 5, complete: false)),
            ("{\"backfill_edge_ms\": 1702164400000}", .init(edgeMs: 1_702_164_400_000, complete: false)),
            ("{\"backfill_edge_ms\": null, \"backfill_complete\": true}", restart),
            ("{\"backfill_edge_ms\": \"1702164400000\"}", restart),
            ("{\"backfill_edge_ms\": -1}", restart),
            ("{\"backfill_edge_ms\": 1702164400000.5}", restart),
            ("{\"backfill_edge_ms\": 1.5e12}", restart),
            ("{\"backfill_edge_ms\": true}", restart),
            ("{\"backfill_edge_ms\": [1]}", restart),
            ("{\"backfill_edge_ms\": {\"ms\": 1}}", restart),
            ("{\"backfill_edge_ms\": 99999999999999999999}", restart),
        ]
        for (json, want) in rows {
            XCTAssertEqual(try cursor(fromJSON: json), want, json)
        }
    }

    /// An unreadable edge with a watermark is not the legacy complete state:
    /// the plan walks the backfill from under the delta to the horizon, and
    /// a crawl that walks it all completes the backfill.
    func testAnUnreadableEdgeWithAWatermarkRestartsTheBackfill() throws {
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": NSNull(), "backfill_complete": true])
        let p = crawl(at: now) { _, _ in .complete }
        XCTAssertEqual(p[0].kind, "delta")
        XCTAssertEqual(p[1].window.toMs, p[0].window.fromMs)
        assertContiguousToHorizon(p)
        XCTAssertTrue(MailCrawler.existingBackfillCursor().complete)
        XCTAssertEqual(try state()["backfill_edge_ms"] as? Int64, horizon)
    }

    // ── concurrent writers (S8, review) ──

    /// A heartbeat that keeps the cursor and the watermark reads them under
    /// the same lock it replaces the file with, so one racing the writes
    /// that move them never puts an older edge or watermark back.
    func testConcurrentWritesNeverPutBackAnOlderEdgeOrWatermark() throws {
        try seed(["mail_completed_at": now - 10 * day, "backfill_edge_ms": now])
        let moves = 150
        let group = DispatchGroup()
        DispatchQueue.global().async(group: group) {
            for k in 1...moves {
                MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: k, found: 0, window: nil,
                                       watermarkMs: self.now - 10 * self.day + Int64(k),
                                       backfill: .init(edgeMs: self.now - Int64(k) * self.day, complete: false))
            }
        }
        DispatchQueue.global().async(group: group) {
            for k in 1...(moves * 2) {
                MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: k, found: 0, window: "hb")
            }
        }
        XCTAssertEqual(group.wait(timeout: .now() + 60), .success)
        XCTAssertEqual(MailCrawler.existingBackfillCursor().edgeMs, now - Int64(moves) * day)
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now - 10 * day + Int64(moves))
    }

    // ── the 20,000-message cap (S9, review) ──

    /// The bound the edge's guarantee rests on: every walk plan covers the
    /// same 20,000 newest positions of a mailbox whatever the window, so a
    /// walk that ends at the cap cannot read further in a later crawl.
    func testTheWalkCapIsTheMailboxsNewestTwentyThousand() {
        let newestFirst = MailAE.walkPlan(total: 50_000, walkLimit: 20_000, chunkSize: 12, newestFirst: true,
                                          avoidWidth: 7).plan
        XCTAssertEqual(newestFirst.first?.lowerBound, 1)
        XCTAssertEqual(newestFirst.map(\.upperBound).max(), 20_000)
        let oldestFirst = MailAE.walkPlan(total: 50_000, walkLimit: 20_000, chunkSize: 12, newestFirst: false,
                                          avoidWidth: 7).plan
        XCTAssertEqual(oldestFirst.map(\.lowerBound).min(), 30_001)
        XCTAssertEqual(oldestFirst.first?.upperBound, 50_000)
    }

    /// int-gmrvvh#ac6: crawls that each fail after a few windows still reach
    /// the horizon, one after another, without `--full`.
    func testCrawlsThatKeepFailingStillReachTheHorizon() throws {
        var at = now
        var crawls = 0
        while !MailCrawler.existingBackfillCursor().complete {
            crawls += 1
            XCTAssertLessThan(crawls, 20, "the backfill never completed")
            if crawls >= 20 { break }
            crawl(at: at) { i, _ in i == 4 ? .failed : .complete }
            at += 3_600_000
        }
        XCTAssertGreaterThan(crawls, 1)
        XCTAssertNotNil(MailCrawler.existingMailCompletedAtMs())
    }

    /// int-gmrvvh#ac6: `--full` after a complete backfill starts over: the
    /// reset is written before the first window, and a failure in its lead
    /// leaves the old watermark and the reset edge, so the next crawl walks
    /// the whole span again.
    func testForceFullStartsOverAndAFailureKeepsTheReset() throws {
        crawl(at: now) { _, _ in .complete }
        XCTAssertTrue(MailCrawler.existingBackfillCursor().complete)
        let later = now + day
        crawl(at: later, forceFull: true) { i, _ in i == 0 ? .failed : .complete }
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), now)
        XCTAssertEqual(MailCrawler.existingBackfillCursor(),
                       MailCrawler.BackfillCursor(edgeMs: later, complete: false))
        let next = crawl(at: later + 3_600_000) { _, _ in .complete }
        assertContiguousToHorizon(next, nowMs: later + 3_600_000)
        XCTAssertLessThanOrEqual(next[1].window.toMs, later)
    }

    func testBackfillProgressIgnoresWindowsBelowAnUncrossedEdge() {
        var progress = MailCrawler.BackfillProgress(
            nowMs: now, start: .init(edgeMs: now - 100 * day, complete: false))
        let below = MailCrawler.PlannedWindow(window: CrawlWindow(fromMs: now - 120 * day, toMs: now - 110 * day),
                                              kind: "backfill")
        XCTAssertFalse(progress.windowCompleted(below))
        XCTAssertEqual(progress.cursor.edgeMs, now - 100 * day)
        XCTAssertNil(progress.watermarkMs)
        let delta = MailCrawler.PlannedWindow(window: CrawlWindow(fromMs: now - 3 * day, toMs: now), kind: "delta")
        XCTAssertTrue(progress.windowCompleted(delta))
        XCTAssertEqual(progress.watermarkMs, now)
        XCTAssertEqual(progress.cursor.edgeMs, now - 100 * day)
    }
}
