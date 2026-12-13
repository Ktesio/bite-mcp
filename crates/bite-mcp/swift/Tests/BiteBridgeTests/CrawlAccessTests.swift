import XCTest
import EventKit
import Contacts
@testable import BiteCrawlCore

/// int-s3zjz1: a crawl that cannot reach Mail names one reason and stops
/// instead of retrying for a day. The access gate runs against injected
/// probes and a scratch state file, so no case asks Mail or TCC anything;
/// the tripwires read the sources as text.
final class CrawlAccessTests: XCTestCase {
    private var scratch: URL!

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-access-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = scratch.appendingPathComponent("crawl-state.json")
        MirrorLog.shared.reset()
    }

    override func tearDownWithError() throws {
        MailCrawler.statePathOverride = nil
        MirrorLog.shared.reset()
        try? FileManager.default.removeItem(at: scratch)
    }

    private func stateFile() throws -> [String: Any] {
        let data = try Data(contentsOf: MailCrawler.statePath())
        return try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    /// The worker's own progress closure, as main.swift writes it: it
    /// re-publishes the state with the last window and nothing else.
    private func echo(_ state: String, _ processed: Int, _ found: Int) {
        MailCrawler.writeState(jobID: "crawl-1", state: state, processed: processed, found: found,
                               window: CrawlState.shared.currentWindow)
    }

    /// A previous crawl's failure streak, as the file holds it.
    private func seedFailures(_ n: Int) {
        MailCrawler.writeState(jobID: "crawl-0", state: "failed", processed: 0, found: 0,
                               window: "earlier", failures: n)
    }

    private let probeShape = try! NSRegularExpression(pattern: "^[a-z_]{1,32}:(-?[0-9]{1,6}|none)$")

    private func matchesProbeShape(_ token: String) -> Bool {
        probeShape.firstMatch(in: token, range: NSRange(token.startIndex..., in: token)) != nil
    }

    // ── the vocabulary (int-s3zjz1#ac1) ──

    func testAProbeCodeMapsToOneReason() {
        // int-s3zjz1#ac1
        let table: [(Int?, AccessReason)] = [
            (-1743, .needsPermission),   // errAEEventNotPermitted: refused
            (-1744, .needsPermission),   // errAEEventWouldRequireUserConsent: not asked yet
            (-600, .mailNotRunning),     // procNotFound
            (-1712, .mailUnresponsive),  // errAETimeout
            (nil, .mailUnresponsive),    // no answer before the deadline
            (-1719, .mailUnresponsive),  // a script error that is not about access
            (-1708, .mailUnresponsive),
            (12345, .mailUnresponsive),
        ]
        for (code, reason) in table {
            XCTAssertEqual(AccessReason.forProbe(code: code), reason, "code \(String(describing: code))")
        }
    }

    func testAGrantedProbeHasNoReason() {
        // int-s3zjz1#ac1: 0 is access granted, not a failure to name
        XCTAssertNil(AccessProbe(name: AccessProbe.mailAutomation, code: 0).reason)
        XCTAssertEqual(AccessProbe(name: AccessProbe.mailAutomation, code: -1743).reason, .needsPermission)
    }

    func testOnlyUnresponsiveIsWorthAWait() {
        // int-s3zjz1#ac2
        XCTAssertTrue(AccessReason.needsPermission.blocks)
        XCTAssertTrue(AccessReason.mailNotRunning.blocks)
        XCTAssertFalse(AccessReason.mailUnresponsive.blocks)
    }

    func testTheWordsAreTheOnesTheRustSideReads() {
        // int-s3zjz1#ac1: one vocabulary for the worker, the mirrors and the status
        XCTAssertEqual(AccessReason.allCases.map(\.rawValue),
                       ["needs_permission", "mail_not_running", "mail_unresponsive"])
        let denied = MirrorLog.entry(atMs: 1, outcome: .denied)
        XCTAssertEqual(denied["reason"] as? String, AccessReason.needsPermission.rawValue)
    }

    func testTheProbeTokenIsNameColonCode() {
        // int-s3zjz1#ac2
        XCTAssertEqual(AccessProbe(name: AccessProbe.mailAccounts, code: -1743).token, "mail_accounts:-1743")
        XCTAssertEqual(AccessProbe(name: AccessProbe.mailAutomation, code: -600).token, "mail_automation:-600")
        XCTAssertEqual(AccessProbe(name: AccessProbe.mailAutomation, code: nil).token, "mail_automation:none")
        let cases: [(String, Int?)] = [
            ("mail_accounts", -1743), ("mail_automation", nil), ("mail_automation", 0),
            ("Mail Accounts!", -1744), (String(repeating: "x", count: 40), 1_000_000), ("", -1),
        ]
        for (name, code) in cases {
            let token = AccessProbe.token(name: name, code: code)
            XCTAssertTrue(matchesProbeShape(token), "\(token)")
        }
        XCTAssertEqual(AccessProbe.token(name: "x", code: 1_000_000), "x:none")
    }

    // ── the gate (int-s3zjz1#ac2, ac6) ──

    func testARefusedPermissionBlocksOnceAndKeepsFailures() throws {
        // int-s3zjz1#ac2
        seedFailures(3)
        var listed = 0
        var slept = 0
        let out = MailCrawler.awaitMailAccess(
            jobID: "crawl-1",
            access: { AccessProbe(name: AccessProbe.mailAutomation, code: -1743) },
            accounts: { listed += 1; return (["iCloud"], nil) },
            sleep: { _ in slept += 1 },
            progress: echo)
        XCTAssertEqual(out, .stopped("blocked"))
        XCTAssertEqual(listed, 0, "no script runs once the check refused")
        XCTAssertEqual(slept, 0, "one attempt, no wait")
        let file = try stateFile()
        XCTAssertEqual(file["state"] as? String, "blocked")
        XCTAssertEqual(file["reason"] as? String, "needs_permission")
        XCTAssertEqual(file["probe"] as? String, "mail_automation:-1743")
        XCTAssertEqual(file["failures"] as? Int, 3, "a block is not a failure")
        XCTAssertEqual(file["window"] as? String, AccessReason.needsPermission.sentence)
    }

    func testNotAskedYetIsAlsoNeedsPermission() throws {
        // int-s3zjz1#ac2
        let out = MailCrawler.awaitMailAccess(
            jobID: "crawl-1",
            access: { AccessProbe(name: AccessProbe.mailAutomation, code: -1744) },
            accounts: { XCTFail("no script before access"); return (nil, nil) },
            sleep: { _ in XCTFail("no wait") },
            progress: echo)
        XCTAssertEqual(out, .stopped("blocked"))
        XCTAssertEqual(try stateFile()["reason"] as? String, "needs_permission")
    }

    func testAClosedMailBlocksAtOnce() throws {
        // int-s3zjz1#ac6
        seedFailures(1)
        let out = MailCrawler.awaitMailAccess(
            jobID: "crawl-1",
            access: { AccessProbe(name: AccessProbe.mailAutomation, code: -600) },
            accounts: { XCTFail("no script against a closed Mail"); return (nil, nil) },
            sleep: { _ in XCTFail("no wait") },
            progress: echo)
        XCTAssertEqual(out, .stopped("blocked"))
        let file = try stateFile()
        XCTAssertEqual(file["state"] as? String, "blocked")
        XCTAssertEqual(file["reason"] as? String, "mail_not_running")
        XCTAssertEqual(file["probe"] as? String, "mail_automation:-600")
        XCTAssertEqual(file["failures"] as? Int, 1)
    }

    func testAListingRefusedAfterAGrantBlocksWithTheListingAsProbe() throws {
        // int-s3zjz1#ac2
        let out = MailCrawler.awaitMailAccess(
            jobID: "crawl-1",
            access: { AccessProbe(name: AccessProbe.mailAutomation, code: 0) },
            accounts: { (nil, -1743) },
            sleep: { _ in XCTFail("no wait") },
            progress: echo)
        XCTAssertEqual(out, .stopped("blocked"))
        XCTAssertEqual(try stateFile()["probe"] as? String, "mail_accounts:-1743")
    }

    func testACheckThatDoesNotAnswerRunsNoScript() throws {
        // dec-b3hffa: only a granted check (code 0) lets a script run; a
        // slow or unmapped answer may mean access was never asked
        for code in [nil, -1712, -50, 1] as [Int?] {
            var states: [String] = []
            let out = MailCrawler.awaitMailAccess(
                jobID: "crawl-1", maxWaitAttempts: 2, waitInterval: 1,
                access: { AccessProbe(name: AccessProbe.mailAutomation, code: code) },
                accounts: { XCTFail("no script before a granted check (\(String(describing: code)))"); return (nil, nil) },
                sleep: { _ in },
                progress: { state, p, f in states.append(state); self.echo(state, p, f) })
            XCTAssertEqual(out, .stopped("failed"), "\(String(describing: code))")
            XCTAssertEqual(states, ["waiting_mail", "waiting_mail", "failed"])
        }
    }

    func testTheWaitingWindowNamesNoMailText() throws {
        // dec-8rh1vh: Mail's own error text can name an account or a mailbox
        lastError = "Can't get account \"x@y.com\" of mailbox \"Clients\""
        _ = MailCrawler.awaitMailAccess(
            jobID: "crawl-1", maxWaitAttempts: 1, waitInterval: 1,
            access: { AccessProbe(name: AccessProbe.mailAutomation, code: 0) },
            accounts: { (nil, -1712) },
            sleep: { _ in }, progress: { state, p, f in
                if state == "waiting_mail" {
                    let window = (try? self.stateFile()["window"] as? String) ?? ""
                    XCTAssertFalse(window.contains("x@y.com"), window)
                    XCTAssertFalse(window.contains("Clients"), window)
                }
                self.echo(state, p, f)
            })
    }

    func testAnEchoOfABlockOnlyKeepsTokensTheWorkerCouldHaveWritten() throws {
        MailCrawler.writeState(jobID: "crawl-1", state: "blocked", processed: 0, found: 0, window: "w",
                               reason: "/Users/x/Mail", probe: "/Users/x/Mail/Clients")
        echo("blocked", 0, 0)
        let file = try stateFile()
        XCTAssertNil(file["reason"], "a word outside the vocabulary is not echoed")
        XCTAssertNil(file["probe"], "a probe outside the token shape is not echoed")
    }

    func testTheProbeTokenShapeIsOneFunction() {
        for text in ["mail_automation:-1743", "mail_accounts:none", "a:0"] { XCTAssertTrue(AccessProbe.isToken(text), text) }
        for text in ["", ":1", "a:", "a:1:2", "A:1", "mail accounts:1", "/Users/x:1", "a:1234567", "a:--1", "a:x",
                     String(repeating: "a", count: 33) + ":1"] {
            XCTAssertFalse(AccessProbe.isToken(text), text)
        }
    }

    func testOnlyAFullGrantLetsAMirrorRead() {
        for status in [EKAuthorizationStatus.notDetermined, .restricted, .denied] {
            XCTAssertFalse(MirrorAccess.granted(status), "\(status)")
        }
        if #available(macOS 14.0, *) {
            XCTAssertTrue(MirrorAccess.granted(EKAuthorizationStatus.fullAccess))
            XCTAssertFalse(MirrorAccess.granted(EKAuthorizationStatus.writeOnly))
        }
        XCTAssertTrue(MirrorAccess.granted(CNAuthorizationStatus.authorized))
        for status in [CNAuthorizationStatus.notDetermined, .restricted, .denied] {
            XCTAssertFalse(MirrorAccess.granted(status), "\(status)")
        }
    }

    func testAGrantedProbeGoesOnToTheAccounts() throws {
        // int-s3zjz1#ac2
        seedFailures(2)
        let out = MailCrawler.awaitMailAccess(
            jobID: "crawl-1",
            access: { AccessProbe(name: AccessProbe.mailAutomation, code: 0) },
            accounts: { (["iCloud", "Work"], nil) },
            sleep: { _ in XCTFail("no wait") },
            progress: echo)
        XCTAssertEqual(out, .accounts(["iCloud", "Work"]))
        XCTAssertEqual(try stateFile()["state"] as? String, "failed", "the gate writes nothing on a grant")
    }

    func testAnUnresponsiveMailWaitsItsBudgetThenFails() throws {
        // int-s3zjz1#ac2
        seedFailures(4)
        var sleeps: [TimeInterval] = []
        var states: [String] = []
        let out = MailCrawler.awaitMailAccess(
            jobID: "crawl-1", maxWaitAttempts: 3, waitInterval: 7,
            access: { AccessProbe(name: AccessProbe.mailAutomation, code: nil) },
            accounts: { (nil, -1712) },
            sleep: { sleeps.append($0) },
            progress: { state, p, f in states.append(state); self.echo(state, p, f) })
        XCTAssertEqual(out, .stopped("failed"))
        XCTAssertEqual(sleeps, [7, 7, 7])
        XCTAssertEqual(states, ["waiting_mail", "waiting_mail", "waiting_mail", "failed"])
        let file = try stateFile()
        XCTAssertEqual(file["state"] as? String, "failed")
        XCTAssertEqual(file["failures"] as? Int, 5)
        XCTAssertNil(file["reason"], "a failure is not a block")
        XCTAssertNil(file["probe"])
    }

    func testAWaitTurnsIntoABlockWhenTheProbeSaysSo() throws {
        // int-s3zjz1#ac2, int-s3zjz1#ac6
        seedFailures(0)
        var attempt = 0
        var slept = 0
        let out = MailCrawler.awaitMailAccess(
            jobID: "crawl-1", maxWaitAttempts: 10, waitInterval: 60,
            access: {
                attempt += 1
                return AccessProbe(name: AccessProbe.mailAutomation, code: attempt == 1 ? nil : -600)
            },
            accounts: { (nil, nil) },
            sleep: { _ in slept += 1 },
            progress: echo)
        XCTAssertEqual(out, .stopped("blocked"))
        XCTAssertEqual(slept, 1)
        let file = try stateFile()
        XCTAssertEqual(file["reason"] as? String, "mail_not_running")
        XCTAssertEqual(file["failures"] as? Int, 0)
    }

    // ── the state file's tokens ──

    func testReasonAndProbeBelongToTheWriteThatGivesThem() throws {
        // int-s3zjz1#ac2
        seedFailures(2)
        MailCrawler.writeState(jobID: "crawl-1", state: "blocked", processed: 0, found: 0,
                               window: "w", reason: "needs_permission", probe: "mail_automation:-1743")
        // the progress echo of the block keeps them
        echo("blocked", 0, 0)
        var file = try stateFile()
        XCTAssertEqual(file["reason"] as? String, "needs_permission")
        XCTAssertEqual(file["probe"] as? String, "mail_automation:-1743")
        XCTAssertEqual(file["failures"] as? Int, 2)
        // the next crawl's first write has neither
        MailCrawler.writeState(jobID: "crawl-2", state: "running", processed: 0, found: 0, window: nil)
        file = try stateFile()
        XCTAssertNil(file["reason"])
        XCTAssertNil(file["probe"])
        MailCrawler.writeState(jobID: "crawl-2", state: "done", processed: 0, found: 0, window: nil, failures: 0)
        XCTAssertNil(try stateFile()["reason"])
    }

    func testBlockedIsATerminalState() {
        // int-s3zjz1#ac2
        XCTAssertTrue(MailCrawler.isTerminalState("blocked"))
        XCTAssertFalse(MailCrawler.isTerminalState("waiting_mail"))
    }

    // ── source tripwires (int-s3zjz1#ac4, ac6) ──

    /// Sources/ of this package, from this file's own path.
    private static var sourcesDir: URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()  // BiteBridgeTests
            .deletingLastPathComponent()  // Tests
            .deletingLastPathComponent()  // package root
            .appendingPathComponent("Sources", isDirectory: true)
    }

    private func coreSources() throws -> [(name: String, text: String)] {
        let dir = Self.sourcesDir.appendingPathComponent("BiteCrawlCore", isDirectory: true)
        let files = try FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil)
            .filter { $0.pathExtension == "swift" }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
        XCTAssertTrue(files.contains { $0.lastPathComponent == "MailCrawler.swift" }, "sources not found at \(dir)")
        return try files.map { ($0.lastPathComponent, try String(contentsOf: $0, encoding: .utf8)) }
    }

    private func mainSource() throws -> String {
        try String(contentsOf: Self.sourcesDir.appendingPathComponent("BiteCrawlMain/main.swift"), encoding: .utf8)
    }

    /// The text from `start` to the next `end` after it.
    private func span(_ text: String, from start: String, to end: String) throws -> String {
        let begin = try XCTUnwrap(text.range(of: start), "\(start) not found")
        let rest = text[begin.upperBound...]
        let stop = rest.range(of: end)?.lowerBound ?? rest.endIndex
        return String(text[begin.lowerBound..<stop])
    }

    /// Code without its comments: a comment may say what the code never does.
    private func code(_ text: String) -> String {
        text.split(separator: "\n", omittingEmptySubsequences: false).map { line -> String in
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("//") { return "" }
            if let r = line.range(of: " // ") { return String(line[..<r.lowerBound]) }
            return String(line)
        }.joined(separator: "\n")
    }

    private func count(_ needle: String, in text: String) -> Int {
        text.components(separatedBy: needle).count - 1
    }

    func testOnlyTheExplicitAskMayRaiseTheDialog() throws {
        // int-s3zjz1#ac4
        let sources = try coreSources()
        let main = try mainSource()
        let all = sources.map(\.text).joined(separator: "\n") + "\n" + main
        // one asking call for Mail and one for Notes, each in its own
        // explicit ask
        XCTAssertEqual(count("askUserIfNeeded: true", in: all), 2)
        let mailAE = try XCTUnwrap(sources.first { $0.name == "MailAE.swift" }?.text)
        let ask = try span(mailAE, from: "func automationAccessAskingUser", to: "\n    }\n")
        XCTAssertEqual(count("askUserIfNeeded: true", in: ask), 1, "only inside the explicit ask")
        let notesAsk = try span(mailAE, from: "func notesAutomationAccessAskingUser", to: "\n    }\n")
        XCTAssertEqual(count("askUserIfNeeded: true", in: notesAsk), 1, "only inside the explicit Notes ask")
        let check = try span(mailAE, from: "func automationAccess()", to: "\n    }\n")
        XCTAssertTrue(check.contains("askUserIfNeeded: false"))
        let notesCheck = try span(mailAE, from: "func notesAutomationAccess()", to: "\n    }\n")
        XCTAssertTrue(notesCheck.contains("askUserIfNeeded: false"))
        // main.swift reaches the ask only behind --ask
        let probe = try span(main, from: "if probeMail {", to: "exit(0)")
        XCTAssertTrue(probe.contains("askRequested ? MailAE.automationAccessAskingUser() : MailAE.automationAccess()"))
        XCTAssertEqual(count("AskingUser", in: code(main)), 1)
        // the permission call has one definition and four wrappers (Mail's
        // and Notes' check and ask), and its only other argument position
        // is a literal in them
        XCTAssertEqual(count("determinePermission(", in: code(all)), 5)
        XCTAssertEqual(count("AEDeterminePermissionToAutomateTarget", in: code(all)), 1)
    }

    func testTheCrawlJobCallsNothingThatCanRaiseADialog() throws {
        // int-s3zjz1#ac4
        let crawler = try XCTUnwrap(try coreSources().first { $0.name == "MailCrawler.swift" }?.text)
        // runJob and the gate defined after it, up to the next public function
        let job = code(try span(crawler, from: "public static func runJob", to: "public static func zeroYieldSkipReason"))
        XCTAssertTrue(job.contains("func awaitMailAccess"), "the gate is inside the span the tripwire reads")
        for banned in ["askUserIfNeeded: true", "requestAccess", "requestFullAccess", "AEDeterminePermissionToAutomateTarget"] {
            XCTAssertFalse(job.contains(banned), banned)
        }
        let asking = try NSRegularExpression(pattern: "[A-Za-z_]*(Ask|[Pp]rompt)[A-Za-z_]*\\s*\\(")
        let hits = asking.matches(in: job, range: NSRange(job.startIndex..., in: job))
            .compactMap { Range($0.range, in: job).map { String(job[$0]) } }
        XCTAssertEqual(hits, [], "the crawl calls no asking function")
        // the check comes before the first script
        let runJob = try span(job, from: "public static func runJob", to: "enum MailAccess")
        let gate = try XCTUnwrap(runJob.range(of: "awaitMailAccess("))
        let script = try XCTUnwrap(runJob.range(of: "MailAE.mailboxList("))
        XCTAssertLessThan(gate.lowerBound, script.lowerBound)
        // nothing talks to Mail before the gate, whatever it is called
        XCTAssertFalse(runJob[..<gate.lowerBound].contains("MailAE."), "a script call before the gate")
        XCTAssertTrue(job.contains("MailAE.automationAccess()"))
    }

    private func requests(in text: String) throws -> [String] {
        let asking = try NSRegularExpression(pattern: "request\\w*Access\\w*")
        return asking.matches(in: text, range: NSRange(text.startIndex..., in: text))
            .compactMap { Range($0.range, in: text).map { String(text[$0]) } }
    }

    func testNoMirrorAsksForAccess() throws {
        // dec-b3hffa: the mirrors read the state macOS holds and never ask;
        // the one place a request is made is Mirrors.askForAccess
        var seenMirrors = false
        for (name, text) in try coreSources() {
            var body = code(text)
            if name == "Mirrors.swift" {
                seenMirrors = true
                let ask = try span(body, from: "public static func askForAccess", to: "\n    }\n")
                XCTAssertEqual(try requests(in: ask), [
                    "requestFullAccessToEvents", "requestAccess",
                    "requestFullAccessToReminders", "requestAccess",
                    "requestAccess",
                ], "the ask asks for the three sources, and nothing else")
                XCTAssertEqual(count("func askForAccess", in: body), 1)
                // Notes automation is asked here too, only when never asked
                XCTAssertEqual(count("notesAutomationAccessAskingUser()", in: ask), 1)
                XCTAssertTrue(ask.contains("MailAE.notesAutomationAccess().code == -1744"), ask)
                body = body.replacingOccurrences(of: ask, with: "")
            }
            XCTAssertEqual(try requests(in: body), [], "\(name) asks for access outside askForAccess")
        }
        XCTAssertTrue(seenMirrors, "Mirrors.swift not found")
        XCTAssertEqual(try requests(in: code(try mainSource())), [], "main.swift asks for access itself")
        // the crawl job reaches no asking function
        let crawler = try XCTUnwrap(try coreSources().first { $0.name == "MailCrawler.swift" }?.text)
        let job = code(try span(crawler, from: "public static func runJob", to: "public static func zeroYieldSkipReason"))
        XCTAssertFalse(job.contains("askForAccess"))
        XCTAssertEqual(try requests(in: job), [])
    }

    func testOnlyTheExplicitAskReachesTheMirrorsAsk() throws {
        // dec-b3hffa: main.swift asks for the mirrors' sources only inside
        // the probe, behind --ask
        let main = code(try mainSource())
        XCTAssertEqual(count("askForAccess", in: main), 1)
        let probe = try span(main, from: "if probeMail {", to: "exit(0)")
        let behindAsk = try span(probe, from: "if askRequested {", to: "\n    }\n")
        XCTAssertTrue(behindAsk.contains("Mirrors.askForAccess()"), behindAsk)
        // after the Mail ask
        let mail = try XCTUnwrap(probe.range(of: "MailAE.automationAccessAskingUser()"))
        let mirrors = try XCTUnwrap(probe.range(of: "Mirrors.askForAccess()"))
        XCTAssertLessThan(mail.lowerBound, mirrors.lowerBound)
        // no other file of the worker calls it
        for (name, text) in try coreSources() where name != "Mirrors.swift" {
            XCTAssertFalse(code(text).contains("askForAccess"), name)
        }
    }

    func testTheNotesMirrorHasNoAskPathOutsideAskForAccess() throws {
        // dec-86v03a, dec-b3hffa: the Notes mirror reads the state macOS
        // holds; the one place Notes automation is asked is askForAccess
        let sources = try coreSources()
        let notes = code(try XCTUnwrap(sources.first { $0.name == "NotesMirror.swift" }?.text,
                                       "NotesMirror.swift not found"))
        for banned in ["askUserIfNeeded", "AskingUser", "askForAccess", "AEDeterminePermissionToAutomateTarget",
                       "determinePermission("] {
            XCTAssertFalse(notes.contains(banned), banned)
        }
        XCTAssertEqual(try requests(in: notes), [])
        XCTAssertTrue(notes.contains("MailAE.notesAutomationAccess()"), "the mirror's check is the non-asking one")
        // the asking wrapper: defined once, called once, inside askForAccess
        let all = code(sources.map(\.text).joined(separator: "\n") + "\n" + (try mainSource()))
        XCTAssertEqual(count("notesAutomationAccessAskingUser()", in: all), 2)
        let mirrors = code(try XCTUnwrap(sources.first { $0.name == "Mirrors.swift" }?.text))
        let ask = try span(mirrors, from: "public static func askForAccess", to: "\n    }\n")
        XCTAssertTrue(ask.contains("MailAE.notesAutomationAccessAskingUser()"))
        // and the mirror's run reads nothing before Notes is known to run
        let run = try span(notes, from: "static func notesOutcome", to: "let items: [NoteItem]")
        let running = try XCTUnwrap(run.range(of: "source.isRunning()"))
        let access = try XCTUnwrap(run.range(of: "source.accessCode()"))
        XCTAssertLessThan(running.lowerBound, access.lowerBound)
    }

    func testBiteNeverLaunchesMail() throws {
        // int-s3zjz1#ac6
        let launching = try NSRegularExpression(
            pattern: "\\b(launch|activate|launchApplication|openApplication|NSWorkspace|Process)\\b")
        for (name, text) in try coreSources() {
            let body = code(text)
            let hits = launching.matches(in: body, range: NSRange(body.startIndex..., in: body))
                .compactMap { Range($0.range, in: body).map { String(body[$0]) } }
            XCTAssertEqual(hits, [], name)
        }
    }
}
