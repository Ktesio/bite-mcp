// bite-crawl — detached worker process.
//
// Spawned by the Rust control plane (`bite index rebuild`, bulk tools).
// Modes:
//   --crawl-worker              30-day Mail window + 10-day backfill + mirrors
//                               (Calendar, Reminders, Contacts, Notes,
//                               Messages)
//                               (delta window since the last completed crawl
//                               when fresh, then the backfill resumed from
//                               its cursor until it reaches the horizon;
//                               --full resets the cursor and forces the full
//                               schedule; --skip-mirrors <a,b,...> leaves the
//                               named mirrors out, dec-ksw310)
//                               Mail is read from its own files on disk
//                               instead (one pass from the snapshot's
//                               watermark, no Apple Event, Mail need not
//                               run) when the pass's probe says ready;
//                               otherwise, or when the disk pass stops
//                               with a not-ready reason, the Apple Events
//                               crawl above. `mail_source` in the crawl
//                               state says which (int-20h904); --full
//                               starts the disk pass from an empty snapshot
//   --bulk-worker --bulk-op …   one-shot bulk Mail operation
//   --probe-mail [--ask]        doctor diagnostic (one-shot Mail OSA probe;
//                               only --ask may show the automation dialog,
//                               and then the Calendar, Reminders,
//                               Contacts and Notes automation dialogs too)
//   --mail-disk-probe [--schema] whether Mail's own database can be read
//                               here: one JSON object with the state token
//                               and, with --schema, table names, column
//                               names and row counts, never a value;
//                               with --emlx [--emlx-count N] (default 5, at
//                               most 20) instead, for the N newest messages
//                               whether their .emlx file was found, how, its
//                               path's shape and size class, never a name,
//                               id, path or value; with --emlx-census
//                               [--emlx-count N] instead, the shape of
//                               Mail's folders (names masked to classes),
//                               the file-name classes in them and where
//                               the N newest messages' ids appear, one
//                               JSON object
//
// ALL Mail access happens in THIS process through the OSA transport
// (NSAppleScript on a serialized executor — raw Apple Event sending returns
// silent null replies on macOS 27). The parent `bite` process never touches
// Mail.

import Foundation
import BiteCrawlCore

// ── args ──
var workerMode = "crawl"
var windowDays = 30
var mailboxFilter: String?
var storeBody = true
var mirrors = true
var skipMirrors = Set<MirrorSource>()
var fullCrawl = false
var bulkOp: String?
var bulkMailbox = "INBOX"
var bulkToMailbox: String?
var bulkAccount: String?
var bulkSelection = BulkSelection()
var setRead: Bool?
var setFlagged: Bool?
var setJunk: Bool?
var probeMail = false
var askRequested = false
var mailDiskProbe = false
var mailDiskSchema = false
var mailDiskEmlx = false
var mailDiskCensus = false

func fatalArg(_ msg: String) -> Never {
    FileHandle.standardError.write(Data("[worker] \(msg)\n".utf8))
    exit(2)
}

// job_id stays a var so the SIGTERM handler (registered before arg parsing)
// can always name a state file even if a signal lands mid-parse.
var jobID = "crawl-\(Int(Date().timeIntervalSince1970))"

// ── signal handling: register BEFORE parsing/probing so a SIGTERM during
// arg parsing or --probe-mail hits our handler, not the default disposition ──
var termSource: DispatchSourceSignal?
let signalQueue = DispatchQueue.global()
termSource = DispatchSource.makeSignalSource(signal: SIGTERM, queue: signalQueue)
termSource?.setEventHandler {
    CrawlState.shared.stop()
    // flush any partial batch; a failed write re-appends the records, so
    // drain once more after giving the walk a moment to notice cancellation
    var flushOK = CrawlState.shared.runFlushPending()
    if CrawlState.shared.isWalkActive {
        _ = CrawlState.shared.waitCancelledObserved(timeout: 2.0)
    }
    flushOK = CrawlState.shared.runFlushPending() && flushOK
    // only a job that actually started gets a cancelled state file — a
    // phantom would suppress auto-respawn for a day on never-crawled installs
    if CrawlState.shared.hasStarted {
        var window = CrawlState.shared.currentWindow
        if !flushOK {
            window = (window.map { $0 + " " } ?? "") + "(flush failed)"
        }
        MailCrawler.writeState(jobID: jobID, state: "cancelled",
                               processed: CrawlState.shared.snapshot.processed,
                               found: CrawlState.shared.snapshot.found,
                               window: window,
                               skipped: MailCrawler.existingSkippedCount() + CrawlState.shared.skippedSoFar)
    }
    exit(0)
}
termSource?.resume()
signal(SIGTERM, SIG_IGN)

// ── parse ──
var it = Array(CommandLine.arguments.dropFirst()).makeIterator()
while let arg = it.next() {
    switch arg {
    case "--crawl-worker": workerMode = "crawl"
    case "--bulk-worker": workerMode = "bulk"
    case "--window-days": windowDays = Int(it.next() ?? "") ?? 30
    case "--mailbox": mailboxFilter = it.next()
    case "--no-body": storeBody = false
    case "--no-mirrors": mirrors = false
    case "--skip-mirrors":
        // the mirrors the person left out of the index (dec-ksw310); a word
        // that names none is said and ignored, never a failed crawl
        let parsed = MirrorSource.parseList(it.next() ?? "")
        skipMirrors = parsed.sources
        for word in parsed.unknown {
            FileHandle.standardError.write(Data("[worker] --skip-mirrors: ignoring unknown mirror \"\(word)\"\n".utf8))
        }
    case "--full": fullCrawl = true
    case "--bulk-op": bulkOp = it.next() ?? "mark"
    case "--bulk-mailbox": bulkMailbox = it.next() ?? "INBOX"
    case "--to-mailbox": bulkToMailbox = it.next()
    case "--bulk-account": bulkAccount = it.next()
    case "--unread":
        // explicit true|false: false scopes to already-read messages
        guard let raw = it.next(), let v = Bool(raw.lowercased()) else {
            fatalArg("--unread expects true|false")
        }
        bulkSelection.unread = v
    case "--older-than-days":
        guard let raw = it.next(), let v = Int(raw), v > 0 else {
            fatalArg("--older-than-days expects a positive integer")
        }
        bulkSelection.olderThanDays = v
    case "--set-read":
        guard let raw = it.next(), let v = Bool(raw.lowercased()) else {
            fatalArg("--set-read expects true|false")
        }
        setRead = v
    case "--set-flagged":
        guard let raw = it.next(), let v = Bool(raw.lowercased()) else {
            fatalArg("--set-flagged expects true|false")
        }
        setFlagged = v
    case "--set-junk":
        guard let raw = it.next(), let v = Bool(raw.lowercased()) else {
            fatalArg("--set-junk expects true|false")
        }
        setJunk = v
    case "--probe-mail": probeMail = true
    case "--ask": askRequested = true
    case "--mail-disk-probe": mailDiskProbe = true
    case "--schema": mailDiskSchema = true
    case "--emlx": mailDiskEmlx = true
    case "--emlx-census": mailDiskCensus = true
    // --emlx-count's value is read by MailEmlxLocate.probeCount below, never
    // consumed here: a missing or bad value is the default, never an exit 2
    default: break
    }
}
if mailDiskProbe {
    // Mail's database on disk (dec-7hgssw): read-only, no Apple Event, no
    // path, account or value in the output; exits 0 whatever the state.
    // With --emlx, where the newest messages' files are (int-p4r0ks): the
    // path's shape only, one JSON object, --schema not printed beside it.
    if mailDiskCensus {
        let count = MailEmlxLocate.probeCount(arguments: Array(CommandLine.arguments.dropFirst()))
        print(MailDiskReader().emlxCensus(count: count).json())
    } else if mailDiskEmlx {
        let count = MailEmlxLocate.probeCount(arguments: Array(CommandLine.arguments.dropFirst()))
        print(MailDiskReader().emlxProbe(count: count).json())
    } else {
        print(MailDisk.probe(schema: mailDiskSchema).json())
    }
    exit(0)
}
if probeMail {
    // Doctor diagnostic: can THIS binary read Mail data through OSA?
    // 0 accounts is a configuration state, not a TCC denial — report
    // it distinctly so doctor doesn't send users permission-chasing.
    // Without --ask the permission is checked first and a script runs only
    // once it is granted (code 0), so the probe never raises the dialog;
    // --ask (passed by `bite daemon probe`, a command a person runs) is the
    // one way this binary asks. Read as a flag of its own, wherever it
    // stands in the arguments, never as another flag's value.
    let access = askRequested ? MailAE.automationAccessAskingUser() : MailAE.automationAccess()
    let n = access.code == 0 ? MailAE.probeMailAccounts() : nil
    let verdict: String
    switch n {
    case .some(let c) where c > 0: verdict = "authorized"
    case .some(let c) where c == 0: verdict = "no_accounts"
    default: verdict = "denied_or_empty"
    }
    var line = "{\"mail_automation\": \"\(verdict)\", \"accounts\": \(n ?? -1)"
    if n == nil {
        // the probe that failed: the check when it did not grant, else the
        // count; a code of 0 or none from the count says nothing, so it is
        // written as none
        let failed = access.code != 0
            ? access
            : AccessProbe(name: AccessProbe.mailAccounts,
                          code: lastTransportError().number.flatMap { $0 == 0 ? nil : $0 })
        let reason = AccessReason.forProbe(code: failed.code)
        line += ", \"reason\": \"\(reason.rawValue)\", \"probe\": \"\(failed.token)\""
    }
    if askRequested {
        line += ", \"asked\": true"
        // The mirrors' sources are asked here too, after Mail and nowhere
        // else: the crawl's mirrors only read what macOS holds.
        let granted = Mirrors.askForAccess()
        let fields = MirrorSource.allCases.map { "\"\($0.rawValue)\": \(granted[$0.rawValue] == true)" }
        line += ", \"mirrors\": {" + fields.joined(separator: ", ") + "}"
    }
    print(line + "}")
    exit(0)
}
if workerMode == "bulk" {
    jobID = "bulk-\(Int(Date().timeIntervalSince1970))"
}

let progress: (String, Int, Int) -> Void = { state, processed, found in
    // Re-publish the last activity label instead of nil: coarse progress
    // reports must not clobber the wait-loop's attempt/diagnostic detail.
    MailCrawler.writeState(jobID: jobID, state: state, processed: processed, found: found,
                           window: CrawlState.shared.currentWindow)
    FileHandle.standardError.write(Data("[worker] \(state) processed=\(processed) found=\(found)\n".utf8))
}

// ── run ──
// A crawl pass begins with every mirror pending (an excluded one excluded);
// each one records how its run went. A bulk job runs no mirrors and carries
// the record it found untouched.
if workerMode == "crawl" {
    MirrorLog.shared.begin(jobID: jobID, atMs: Int64(Date().timeIntervalSince1970 * 1000),
                           excluding: skipMirrors)
    // what Mail's database on disk looks like to this pass (`mail_disk`),
    // probed before anything talks to Mail so it is there while Mail is
    // closed; a crawl filtered to one mailbox copies the file's instead.
    // The probe answers with a state whatever it finds and never fails the
    // crawl. Its state also picks the pass's Mail source: `ready` runs the
    // disk pass (MailCrawler.runMailPass), anything else Apple Events.
    if mailboxFilter == nil {
        MailDiskLog.shared.begin { MailDisk.probe(schema: false) }
    }
}
MailCrawler.writeState(jobID: jobID, state: "running", processed: 0, found: 0, window: nil)

switch workerMode {
case "bulk":
    MailBulk.runBulkWorker(
        op: bulkOp ?? "mark", accountName: bulkAccount, mailboxName: bulkMailbox,
        toMailboxName: bulkToMailbox, selection: bulkSelection,
        setRead: setRead, setFlagged: setFlagged, setJunk: setJunk
    ) { state, count in
        progress(state, count, 0)
    }
case "crawl":
    // pre-job failure streak: the job's own done write zeroes the file's
    // counter, so the post-mirror failed write must bump from THIS value
    // to make consecutive mirror-failure cycles accumulate (1, 2, 3…)
    // toward the ≥5 respawn gate
    let preJobFailures = MailCrawler.existingFailureCount()
    let crawl = MailCrawler.runCrawlWorker(jobID: jobID, windowDays: windowDays, storeBody: storeBody,
                                           mailboxFilter: mailboxFilter, forceFull: fullCrawl,
                                           progress: progress)
    // only a done crawl goes on to the mirrors: a blocked one has written
    // its one state with reason and probe and exits 0 as it is, so the
    // indexer reads the block rather than a done or failed over it
    if crawl.state == "done" {
        var mirrorsOK = true
        if mirrors {
            let staging = MailCrawler.stagingDir()
            // continue the mail job's batch numbering: restarting at 0 would
            // collide with (and drop) mail batches already staged. A mirror
            // in --skip-mirrors is not run at all (its entry says excluded).
            mirrorsOK = Mirrors.pass(excluding: skipMirrors) { source in
                switch source {
                case .calendar:
                    return Mirrors.calendar(staging: staging, jobID: jobID, seq: crawl.seq, progress: progress)
                case .reminders:
                    return Mirrors.reminders(staging: staging, jobID: jobID, seq: crawl.seq, progress: progress)
                case .contacts:
                    return Mirrors.contacts(staging: staging, jobID: jobID, seq: crawl.seq, progress: progress)
                case .notes:
                    // a closed Notes or a refused permission is the mirror's
                    // reason in the record, not a failed crawl: only a batch
                    // that could not be written is false. A full crawl
                    // (`--full`, which `bite index rebuild --full` passes)
                    // reads every note and every message, whatever the
                    // watermark and the cursor say.
                    return Mirrors.notes(staging: staging, jobID: jobID, seq: crawl.seq, progress: progress,
                                         full: fullCrawl)
                case .messages:
                    // the same for Messages: no Full Disk Access or a missing
                    // chat.db is its reason, never a failed crawl
                    return Mirrors.messages(staging: staging, jobID: jobID, seq: crawl.seq, progress: progress,
                                            full: fullCrawl)
                }
            }
        }
        if mirrorsOK {
            // only a genuinely done crawl reports done — never clobber a
            // terminal failed/cancelled state written by the walk
            progress("done", CrawlState.shared.snapshot.processed, CrawlState.shared.snapshot.found)
        } else {
            // a persistent mirror failure must engage the respawn backoff —
            // the done write above zeroed the failure streak, so this failed
            // write bumps the PRE-JOB streak instead
            MailCrawler.writeState(jobID: jobID, state: "failed",
                                   processed: CrawlState.shared.snapshot.processed,
                                   found: CrawlState.shared.snapshot.found,
                                   window: "mirror batch write failed — \(lastError ?? "unknown error")",
                                   failures: preJobFailures + 1)
            FileHandle.standardError.write(Data("[worker] failed: mirror batch write failed\n".utf8))
        }
    }
default:
    break
}
exit(0)
