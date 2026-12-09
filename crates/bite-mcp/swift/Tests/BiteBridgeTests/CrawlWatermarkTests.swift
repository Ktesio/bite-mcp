import XCTest
@testable import BiteCrawlCore

// The crawl-state mail watermark (`mail_completed_at`): a done crawl advances
// it, a `--mailbox` filtered crawl keeps it, so the next delta crawl still
// covers the mailboxes the filter left out. Pure state-file pins — no Mail
// interaction, and the state path is pointed at a scratch file.
final class CrawlWatermarkTests: XCTestCase {
    private let day: Int64 = 86_400_000
    private var scratch: URL!

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-watermark-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = scratch.appendingPathComponent("crawl-state.json")
        CrawlState.shared.setMailboxFiltered(false)
        CrawlState.shared.setJobWatermark(nil)
    }

    override func tearDownWithError() throws {
        MailCrawler.statePathOverride = nil
        CrawlState.shared.setMailboxFiltered(false)
        CrawlState.shared.setJobWatermark(nil)
        try FileManager.default.removeItem(at: scratch)
    }

    private func nowMs() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }

    private func writeDone(_ jobID: String) {
        MailCrawler.writeState(jobID: jobID, state: "done", processed: 3, found: 3, window: nil)
    }

    /// A crawl-state file whose only content is an older watermark — the
    /// shape a filtered rebuild finds after a complete crawl days ago.
    private func seedWatermark(_ ms: Int64) throws {
        let json = "{\"mail_completed_at\": \(ms)}"
        try json.write(to: MailCrawler.statePath(), atomically: true, encoding: .utf8)
    }

    private func planKind() -> String? {
        MailCrawler.crawlPlan(nowMs: nowMs(), lastCompletedAtMs: MailCrawler.existingMailCompletedAtMs(),
                              forceFull: false, windowDays: 30).first?.kind
    }

    // ── unfiltered crawls ──

    func testDoneCrawlStampsTheWatermark() {
        XCTAssertNil(MailCrawler.existingMailCompletedAtMs())
        writeDone("job-a")
        let stamped = MailCrawler.existingMailCompletedAtMs()
        XCTAssertNotNil(stamped)
        // the stamp is "now": the next plan takes the delta path from it
        XCTAssertEqual(planKind(), "delta")
    }

    func testUnfilteredDoneCrawlAdvancesAnOlderWatermark() throws {
        let fiveDaysAgo = nowMs() - 5 * day
        try seedWatermark(fiveDaysAgo)
        writeDone("job-b")
        let stamped = try XCTUnwrap(MailCrawler.existingMailCompletedAtMs())
        XCTAssertGreaterThan(stamped, fiveDaysAgo)
    }

    func testFailedCrawlKeepsTheExistingWatermark() throws {
        let fiveDaysAgo = nowMs() - 5 * day
        try seedWatermark(fiveDaysAgo)
        MailCrawler.writeState(jobID: "job-f", state: "failed", processed: 1, found: 0, window: "boom",
                               failures: 1)
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), fiveDaysAgo)
    }

    func testBulkDoneDoesNotStampTheWatermark() {
        MailCrawler.writeState(jobID: "bulk-1", state: "done", processed: 10, found: 0, window: nil)
        XCTAssertNil(MailCrawler.existingMailCompletedAtMs())
    }

    // ── mailbox-filtered crawls ──

    func testMailboxFilteredDoneCrawlKeepsTheExistingWatermark() throws {
        // the reported shape: the last complete crawl was 5 days ago and a
        // --mailbox rebuild for ONE mailbox finishes now
        let fiveDaysAgo = nowMs() - 5 * day
        try seedWatermark(fiveDaysAgo)
        CrawlState.shared.setMailboxFiltered(true)
        writeDone("job-c")
        XCTAssertEqual(MailCrawler.existingMailCompletedAtMs(), fiveDaysAgo)
        // so the next crawl still deltas from THAT crawl, not from now
        let plan = MailCrawler.crawlPlan(nowMs: nowMs(), lastCompletedAtMs: MailCrawler.existingMailCompletedAtMs(),
                                         forceFull: false, windowDays: 30)
        XCTAssertEqual(plan.first?.kind, "delta")
        XCTAssertLessThan(plan.first?.window.fromMs ?? Int64.max, fiveDaysAgo)
    }

    func testMailboxFilteredDoneCrawlOnANeverCrawledInstallLeavesNoWatermark() {
        CrawlState.shared.setMailboxFiltered(true)
        writeDone("job-d")
        XCTAssertNil(MailCrawler.existingMailCompletedAtMs())
        // nothing was completely crawled yet, so the next crawl is a full one
        XCTAssertNotEqual(planKind(), "delta")
    }

    func testFilteredScopeEndsWithTheJob() throws {
        CrawlState.shared.setMailboxFiltered(true)
        writeDone("job-e")
        XCTAssertNil(MailCrawler.existingMailCompletedAtMs())
        // the next job (a new process in production) crawls everything again
        CrawlState.shared.setMailboxFiltered(false)
        writeDone("job-g")
        XCTAssertNotNil(MailCrawler.existingMailCompletedAtMs())
    }
}
