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

    /// How one window ended: every mailbox walked, one of them skipped,
    /// every one of them skipped (Mail stalled), no mailbox to walk at all,
    /// or a transport error.
    private enum Outcome { case complete, skipped, stalled, empty, failed }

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
            case .stalled: counts = (0, 3)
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

    // ── the retry cap (dec-pr2064) ──

    private typealias Skips = MailCrawler.BackfillSkips
    private typealias Gap = MailCrawler.BackfillGap

    /// The backfill window that ends at `edge` (10 days wide).
    private func backfillWindow(at edge: Int64) -> MailCrawler.PlannedWindow {
        MailCrawler.PlannedWindow(window: CrawlWindow(fromMs: edge - 10 * day, toMs: edge), kind: "backfill")
    }

    /// One crawl's bookkeeping of the window at `edge`, from the cap's state
    /// `skips` it starts with (a fresh `BackfillProgress` per crawl).
    private func skippedCrawl(edge: Int64, skips: Skips) -> MailCrawler.BackfillProgress {
        var progress = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: edge, complete: false),
                                                    skips: skips)
        XCTAssertTrue(progress.windowEnded(backfillWindow(at: edge), walked: 2, skipped: 1))
        return progress
    }

    /// int-qb8863#ac1: the count grows only at the same edge, once per crawl
    /// however many mailboxes were skipped or the window is reported, and a
    /// skip at another edge restarts it at 1.
    func testTheSkipCountGrowsOnlyAtTheSameEdge() {
        let edge = now - 200 * day
        let first = skippedCrawl(edge: edge, skips: Skips())
        XCTAssertEqual(first.skips, Skips(count: 1, edgeMs: edge))
        XCTAssertEqual(first.cursor.edgeMs, edge, "a skipped window keeps the edge")

        // once per crawl: the same window reported again in this crawl, or
        // with more mailboxes skipped, counts nothing more
        var again = first
        XCTAssertFalse(again.windowEnded(backfillWindow(at: edge), walked: 0, skipped: 4))
        XCTAssertEqual(again.skips.count, 1)

        let second = skippedCrawl(edge: edge, skips: first.skips)
        XCTAssertEqual(second.skips, Skips(count: 2, edgeMs: edge))

        // another edge: the count restarts
        let other = now - 150 * day
        let restarted = skippedCrawl(edge: other, skips: second.skips)
        XCTAssertEqual(restarted.skips, Skips(count: 1, edgeMs: other))

        // windows below the edge (after the skipped one in a crawl) count nothing
        var below = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: edge, complete: false))
        XCTAssertFalse(below.windowEnded(backfillWindow(at: edge - 10 * day), walked: 1, skipped: 1))
        XCTAssertEqual(below.skips, Skips())
    }

    /// int-qb8863#ac1: the third skip in a row at one edge crosses the
    /// window: the edge advances as for a complete window, the window is
    /// recorded as a gap (from and to only), the count is cleared, and the
    /// backfill can complete.
    func testTheThirdSkipCrossesTheWindowAndRecordsAGap() {
        XCTAssertEqual(MailCrawler.BackfillProgress.skipCap, 3)
        let edge = now - 200 * day
        let two = Skips(count: 2, edgeMs: edge)
        let third = skippedCrawl(edge: edge, skips: two)
        XCTAssertEqual(third.cursor, MailCrawler.BackfillCursor(edgeMs: edge - 10 * day, complete: false))
        XCTAssertEqual(third.skips, Skips(gaps: [Gap(fromMs: edge - 10 * day, toMs: edge)]))
        XCTAssertNil(third.watermarkMs, "a backfill window never stamps the watermark")

        // the last window before the horizon, crossed, completes the backfill
        let last = horizon + 10 * day
        let crossed = skippedCrawl(edge: last, skips: Skips(count: 2, edgeMs: last))
        XCTAssertEqual(crossed.cursor, MailCrawler.BackfillCursor(edgeMs: horizon, complete: true))
        XCTAssertEqual(crossed.skips.gaps, [Gap(fromMs: horizon, toMs: last)])
    }

    /// int-qb8863#ac1: a window that completes clean clears the count and
    /// its edge, so a later skip starts from 1 again.
    func testACleanWindowResetsTheSkipCount() {
        let edge = now - 200 * day
        var progress = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: edge, complete: false),
                                                    skips: Skips(count: 2, edgeMs: edge,
                                                                 gaps: [Gap(fromMs: 1, toMs: 2)]))
        XCTAssertTrue(progress.windowEnded(backfillWindow(at: edge), walked: 3, skipped: 0))
        XCTAssertEqual(progress.cursor.edgeMs, edge - 10 * day)
        XCTAssertEqual(progress.skips, Skips(gaps: [Gap(fromMs: 1, toMs: 2)]), "gaps stay, the count goes")
        // and the next window skipped counts 1 at the new edge
        XCTAssertTrue(progress.windowEnded(backfillWindow(at: edge - 10 * day), walked: 2, skipped: 1))
        XCTAssertEqual(progress.skips.count, 1)
        XCTAssertEqual(progress.skips.edgeMs, edge - 10 * day)
    }

    /// int-qb8863#ac1: the catch-up window (delta, lead) is not subject to
    /// the cap: skipped on any number of crawls it counts nothing and keeps
    /// the watermark and the edge (dec-js2tcd).
    func testTheCapDoesNotApplyToTheCatchUpWindow() throws {
        // pure: a lead at the edge, skipped on four crawls in a row
        var skips = Skips()
        let lead = MailCrawler.PlannedWindow(window: CrawlWindow(fromMs: now - 30 * day, toMs: now), kind: "lead")
        for _ in 0..<4 {
            var progress = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: now, complete: false),
                                                        skips: skips)
            XCTAssertFalse(progress.windowEnded(lead, walked: 1, skipped: 1))
            XCTAssertEqual(progress.cursor.edgeMs, now)
            skips = progress.skips
        }
        XCTAssertEqual(skips, Skips())

        // through the state file: a delta that reaches over the edge
        let earned = now - 3 * day
        let edge = now - day
        try seed(["mail_completed_at": earned, "backfill_edge_ms": edge, "backfill_complete": false])
        for k in 0..<4 {
            let p = crawl(at: now + Int64(k) * 3_600_000) { i, _ in i == 0 ? .skipped : .complete }
            XCTAssertEqual(p[0].kind, "delta")
        }
        let obj = try state()
        XCTAssertNil(obj["backfill_skip_count"])
        XCTAssertNil(obj["backfill_gaps"])
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), earned)
        XCTAssertEqual(MailCrawler.existingBackfillCursor().edgeMs, edge)
    }

    /// int-qb8863#ac1: three crawls in a row skip the window at one edge
    /// through the state file: the first two write the count, the third
    /// crosses it (the windows under it complete in the same crawl, so the
    /// backfill completes), and the next plan resumes below the gap.
    func testThreeSkippedCrawlsCrossTheWindowThroughTheStateFile() throws {
        let edge = now - 200 * day
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": edge, "backfill_complete": false])
        let atEdge = { (_: Int, w: MailCrawler.PlannedWindow) -> Outcome in
            w.window.toMs == edge ? .skipped : .complete
        }
        crawl(at: now, atEdge)
        XCTAssertEqual(try state()["backfill_skip_count"] as? Int, 1)
        XCTAssertEqual(try state()["backfill_skip_edge_ms"] as? Int64, edge)
        XCTAssertEqual(MailCrawler.existingBackfillCursor().edgeMs, edge)
        crawl(at: now + 3_600_000, atEdge)
        XCTAssertEqual(try state()["backfill_skip_count"] as? Int, 2)
        XCTAssertEqual(MailCrawler.existingBackfillCursor().edgeMs, edge)
        crawl(at: now + 7_200_000, atEdge)
        let obj = try state()
        XCTAssertNil(obj["backfill_skip_count"], "cleared once crossed")
        XCTAssertNil(obj["backfill_skip_edge_ms"])
        let gaps = try XCTUnwrap(obj["backfill_gaps"] as? [[String: Any]])
        XCTAssertEqual(gaps.count, 1)
        XCTAssertEqual(Set(gaps[0].keys), ["from_ms", "to_ms"], "a gap names no mailbox or account")
        XCTAssertEqual(gaps[0]["to_ms"] as? Int64, edge)
        XCTAssertEqual(gaps[0]["from_ms"] as? Int64, edge - 10 * day)
        XCTAssertEqual(obj["backfill_complete"] as? Bool, true)
        XCTAssertEqual(MailCrawler.existingBackfillSkips().gaps, [Gap(fromMs: edge - 10 * day, toMs: edge)])
        XCTAssertEqual(obj["state"] as? String, "done")
    }

    /// int-qb8863#ac1: a crawl that does not reach the window (it failed
    /// earlier) counts nothing.
    func testACrawlThatNeverReachesTheWindowDoesNotCount() throws {
        let edge = now - 200 * day
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": edge, "backfill_complete": false,
                  "backfill_skip_count": 2, "backfill_skip_edge_ms": edge])
        crawl(at: now) { i, w in i == 0 ? .failed : (w.window.toMs == edge ? .skipped : .complete) }
        XCTAssertEqual(MailCrawler.existingBackfillSkips(), Skips(count: 2, edgeMs: edge))
        XCTAssertEqual(MailCrawler.existingBackfillCursor().edgeMs, edge)
    }

    /// int-qb8863#ac1 (pure plan): after the crossing the next plan resumes
    /// below the gap, never walking the crossed window again.
    func testAfterACrossingTheNextPlanResumesBelowTheGap() throws {
        let edge = now - 200 * day
        let crossed = skippedCrawl(edge: edge, skips: Skips(count: 2, edgeMs: edge))
        let gap = try XCTUnwrap(crossed.skips.gaps.last)
        let next = plan(watermark: now - day, edge: crossed.cursor.edgeMs, complete: crossed.cursor.complete)
        XCTAssertEqual(next[0].kind, "delta")
        XCTAssertEqual(next[1].window.toMs, gap.fromMs)
        XCTAssertTrue(next.dropFirst().allSatisfy { $0.window.toMs <= gap.fromMs })
        assertContiguousToHorizon(Array(next.dropFirst()))
    }

    /// int-qb8863#ac1: `--full` clears the gaps, the count and its edge
    /// before its first window.
    func testForceFullClearsTheGapsAndTheCount() throws {
        let edge = now - 200 * day
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": edge, "backfill_complete": false,
                  "backfill_skip_count": 2, "backfill_skip_edge_ms": edge,
                  "backfill_gaps": [["from_ms": edge - 20 * day, "to_ms": edge - 10 * day]]])
        let started = MailCrawler.startBackfill(jobID: "crawl-1", nowMs: now, forceFull: true, windowDays: 30)
        XCTAssertEqual(started.progress.skips, Skips())
        let obj = try state()
        XCTAssertNil(obj["backfill_skip_count"])
        XCTAssertNil(obj["backfill_skip_edge_ms"])
        XCTAssertNil(obj["backfill_gaps"])
        XCTAssertEqual(obj["backfill_edge_ms"] as? Int64, now)

        // without --full the file's state is the start
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": edge,
                  "backfill_skip_count": 2, "backfill_skip_edge_ms": edge])
        let kept = MailCrawler.startBackfill(jobID: "crawl-2", nowMs: now, forceFull: false, windowDays: 30)
        XCTAssertEqual(kept.progress.skips, Skips(count: 2, edgeMs: edge))
    }

    /// int-qb8863#ac1: at most 40 gaps are kept, newest last, both when a
    /// crossing appends one and when the file holds more.
    func testTheGapsAreBoundedTo40() throws {
        XCTAssertEqual(Skips.maxGaps, 40)
        var full = Skips()
        for k in 0..<40 { full.gaps.append(Gap(fromMs: Int64(k) * 10, toMs: Int64(k) * 10 + 5)) }
        let edge = now - 200 * day
        full.count = 2
        full.edgeMs = edge
        let crossed = skippedCrawl(edge: edge, skips: full)
        XCTAssertEqual(crossed.skips.gaps.count, 40)
        XCTAssertEqual(crossed.skips.gaps.first, Gap(fromMs: 10, toMs: 15), "the oldest dropped")
        XCTAssertEqual(crossed.skips.gaps.last, Gap(fromMs: edge - 10 * day, toMs: edge), "the newest last")

        // the reader keeps the newest 40 of a longer list, and drops what
        // it cannot read
        var list: [Any] = (0..<45).map { k -> Any in ["from_ms": k * 10, "to_ms": k * 10 + 5] }
        list.append(["from_ms": -1, "to_ms": 5])
        list.append(["from_ms": 9, "to_ms": 3])
        list.append("x")
        let read = MailCrawler.backfillSkips(in: ["backfill_gaps": list])
        XCTAssertEqual(read.gaps.count, 40)
        XCTAssertEqual(read.gaps.first, Gap(fromMs: 50, toMs: 55))
        XCTAssertEqual(read.gaps.last, Gap(fromMs: 440, toMs: 445))
        // a count with no readable edge is no count
        XCTAssertEqual(MailCrawler.backfillSkips(in: ["backfill_skip_count": 2]), Skips())
        XCTAssertEqual(MailCrawler.backfillSkips(in: ["backfill_skip_count": 2, "backfill_skip_edge_ms": "x"]),
                       Skips())
    }

    /// int-qb8863#ac1: no plan has more backfill windows than `maxGaps`
    /// keeps (the longest, a delta's two days below now down to the
    /// horizon, has 37), so every window of one plan crossed in a row
    /// keeps every gap: none is silently dropped.
    func testNoPlanCanOverflowTheGaps() {
        var longest = 0
        for watermark in [now, now - day, now - 7 * day, now - 8 * day, now - 100 * day, nil] {
            for windowDays in [1, 30] {
                for forceFull in [false, true] {
                    let windows = MailCrawler.crawlPlan(nowMs: now, lastCompletedAtMs: watermark,
                                                        forceFull: forceFull, windowDays: windowDays,
                                                        backfillEdgeMs: now)
                        .filter { $0.kind == "backfill" }
                    longest = max(longest, windows.count)
                }
            }
        }
        XCTAssertEqual(longest, 37, "the longest plan")
        XCTAssertLessThanOrEqual(longest, Skips.maxGaps)

        // all 37 windows of that plan crossed, one after another
        let windows = plan(watermark: now, edge: now).filter { $0.kind == "backfill" }
        XCTAssertEqual(windows.count, 37)
        var skips = Skips()
        var cursor = MailCrawler.BackfillCursor(edgeMs: windows[0].window.toMs, complete: false)
        for w in windows {
            for _ in 0..<MailCrawler.BackfillProgress.skipCap {
                var progress = MailCrawler.BackfillProgress(nowMs: now, start: cursor, skips: skips)
                XCTAssertTrue(progress.windowEnded(w, walked: 1, skipped: 1))
                skips = progress.skips
                cursor = progress.cursor
            }
        }
        XCTAssertTrue(cursor.complete)
        XCTAssertEqual(skips.gaps.count, 37, "no gap of the plan dropped")
        XCTAssertEqual(skips.gaps.first, Gap(fromMs: windows[0].window.fromMs, toMs: windows[0].window.toMs))
    }

    /// int-qb8863#ac1: a window where every mailbox was skipped (Mail busy
    /// or down) neither counts toward the cap nor clears the count, however
    /// many crawls in a row it happens on: it is never crossed. One with a
    /// mailbox walked and one skipped counts, and the third crosses it.
    func testAWindowWithNothingWalkedNeverCountsTowardTheCap() {
        let edge = now - 200 * day
        var skips = Skips()
        for _ in 0..<(MailCrawler.BackfillProgress.skipCap + 2) {
            var progress = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: edge, complete: false),
                                                        skips: skips)
            XCTAssertFalse(progress.windowEnded(backfillWindow(at: edge), walked: 0, skipped: 3))
            XCTAssertEqual(progress.cursor.edgeMs, edge, "the edge stays")
            skips = progress.skips
        }
        XCTAssertEqual(skips, Skips(), "nothing counted, nothing crossed")

        // a running count is kept as it was: not grown, not cleared
        let two = Skips(count: 2, edgeMs: edge)
        var stalled = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: edge, complete: false),
                                                   skips: two)
        XCTAssertFalse(stalled.windowEnded(backfillWindow(at: edge), walked: 0, skipped: 5))
        XCTAssertEqual(stalled.skips, two)
        XCTAssertEqual(stalled.cursor.edgeMs, edge)

        // one mailbox walked and one skipped: counts, and the third crosses
        var counted = MailCrawler.BackfillProgress(nowMs: now, start: .init(edgeMs: edge, complete: false),
                                                   skips: two)
        XCTAssertTrue(counted.windowEnded(backfillWindow(at: edge), walked: 1, skipped: 1))
        XCTAssertEqual(counted.cursor.edgeMs, edge - 10 * day)
        XCTAssertEqual(counted.skips, Skips(gaps: [Gap(fromMs: edge - 10 * day, toMs: edge)]))
    }

    /// int-qb8863#ac1: through the state file, three (and more) crawls in a
    /// row in which every mailbox of the window at the edge was skipped
    /// write no count and no gap, and the edge stays; then one with a
    /// mailbox walked counts 1.
    func testStalledCrawlsThroughTheStateFileNeverCrossTheWindow() throws {
        let edge = now - 200 * day
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": edge, "backfill_complete": false])
        for k in 0..<4 {
            crawl(at: now + Int64(k) * 3_600_000) { _, w in w.window.toMs == edge ? .stalled : .complete }
            let obj = try state()
            XCTAssertNil(obj["backfill_skip_count"], "crawl \(k)")
            XCTAssertNil(obj["backfill_gaps"], "crawl \(k)")
            XCTAssertEqual(MailCrawler.existingBackfillCursor().edgeMs, edge, "crawl \(k)")
        }
        crawl(at: now + 5 * 3_600_000) { _, w in w.window.toMs == edge ? .skipped : .complete }
        XCTAssertEqual(MailCrawler.existingBackfillSkips(), Skips(count: 1, edgeMs: edge))
    }

    /// int-qb8863#ac1: the three keys survive a running write, a failed one,
    /// a bulk job's and a `--mailbox` crawl's, which copy them back untouched
    /// whatever they are handed.
    func testTheSkipKeysSurviveEveryOtherWrite() throws {
        let edge = now - 200 * day
        let gaps: [[String: Any]] = [["from_ms": edge - 20 * day, "to_ms": edge - 10 * day]]
        try seed(["mail_completed_at": now - day, "backfill_edge_ms": edge,
                  "backfill_skip_count": 2, "backfill_skip_edge_ms": edge, "backfill_gaps": gaps])
        let want = Skips(count: 2, edgeMs: edge, gaps: [Gap(fromMs: edge - 20 * day, toMs: edge - 10 * day)])
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 1, found: 1, window: "x")
        XCTAssertEqual(MailCrawler.existingBackfillSkips(), want)
        MailCrawler.writeState(jobID: "crawl-1", state: "failed", processed: 1, found: 1, window: "boom",
                               failures: 1)
        XCTAssertEqual(MailCrawler.existingBackfillSkips(), want)
        MailCrawler.writeState(jobID: "bulk-2", state: "done", processed: 3, found: 0, window: nil,
                               backfill: .init(edgeMs: now, complete: false), skips: Skips())
        XCTAssertEqual(MailCrawler.existingBackfillSkips(), want)
        CrawlState.shared.setMailboxFiltered(true)
        MailCrawler.writeState(jobID: "crawl-3", state: "done", processed: 1, found: 1, window: nil,
                               backfill: .init(edgeMs: horizon, complete: true), skips: Skips())
        CrawlState.shared.setMailboxFiltered(false)
        XCTAssertEqual(MailCrawler.existingBackfillSkips(), want)
        let obj = try state()
        XCTAssertEqual(obj["backfill_skip_count"] as? Int, 2)
        XCTAssertEqual(obj["backfill_skip_edge_ms"] as? Int64, edge)
        XCTAssertEqual((obj["backfill_gaps"] as? [Any])?.count, 1)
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
