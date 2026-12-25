#if os(macOS)
import AppKit
import ApplicationServices
import CoreGraphics
import CryptoKit
import Darwin
import Foundation
import KuvoHelperJob
import os

nonisolated private let log = Logger(subsystem: "run.kuvo.code", category: "box-helper")

/// Kuvo Helper: the program a Mac's box in a home of its own runs under (#333 piece 4; KuvoLink's
/// PROTOCOL.md, "This Mac's box: its helper"). launchd starts it at login (the launch agent
/// `run.kuvo.code.machine`), or the box opens it while Login Items doesn't (`helper start`). It holds no box
/// logic: everything the box does is `kuvo-start`'s and the box's own, as on every computer. It's
/// there for what only a signed program of Kuvo Code's own can be:
///
/// - **what macOS asks about**: it's the parent of `kuvo-start keep` (and so the responsible process
///   of the engine, the bridge and every agent's command), so folders, Screen Recording and the
///   rest are asked for Kuvo Helper, and kept for it;
/// - **the box's host interface** (`BoxHelperHost`): its keys in your Keychain;
/// - **`serve`**, which it starts (`kuvo-start serve`) and keeps running with the vault's secrets on
///   its stdin, never in a file or its environment;
/// - **macOS asking you something**, noted in `run/.system-asking` for the box's watch;
/// - **what macOS allows it** (Screen Recording, Accessibility), noted in `run/permissions.json`
///   for the box to say (`kuvo/box/permissions`): only it can ask macOS that about itself.
@MainActor
public final class BoxHelper {
    let home: URL
    let host: BoxHelperHost?
    /// The children's environment: the few of its own a shell needs (launchd's is clean).
    let environment: [String: String]
    /// Whether macOS is asking you something now (a test's says).
    var asking: () -> Bool = { BoxHelper.systemPromptOpen }

    /// What macOS allows this program now (a test's says): asked in a process of its own each time
    /// (`Permissions.afresh`). Nil where that couldn't be told: the note stays as it is, never
    /// written from what this process was told once (which would undo what you switched on since).
    var allowed: @Sendable () async -> Permissions? = { await Permissions.afresh() }
    /// Asks macOS for one of them (a test's notes it instead).
    var asks: @Sendable (Permissions.Kind) async -> Void = { await Permissions.ask($0) }
    /// The last look asked for, and one asked for that hasn't begun (waiting for the one before),
    /// which a later ask shares: one process at a time, and an earlier look's answer never written
    /// over a later one's.
    private var lastLook: Task<Void, Never>?
    private var nextLook: Task<Void, Never>?

    private var keeper: Child?
    private var serve: Child?
    /// The password `serve` was last started with: what the menu bar item reaches it with.
    private(set) var servePassword: String?
    /// When this helper started: a stop until Kuvo next starts (`run/paused`) made before it was
    /// for the one before it, which this start ends.
    let startedAt = Date()
    /// Whether `serve` started without the vault's file key (the Keychain was locked): started again
    /// once it can be read.
    private var serveLacksFileKey = false
    /// Whether `serve` waits for the Keychain to be unlocked: it can't be this Mac without its link's
    /// keys, so it would only end, and be started again later and later.
    private var serveWaitsForKeychain = false
    private var finishing = false
    private var signals: [DispatchSourceSignal] = []
    private var looking: Task<Void, Never>?
    /// How it goes once everything it started has stopped (a test's only says so).
    var exits: (Int32) -> Void = { Darwin.exit($0) }
    /// Its bundle as it started (`seal(of:)`): a new one put in its place (an update) is seen.
    private let sealAtStart = BoxHelper.seal(of: Bundle.main.bundleURL)

    /// How it exits for launchd to start it again (its launch agent's `KeepAlive` starts it again
    /// after any exit but a clean one, `SuccessfulExit` false): a new bundle in its place. A clean
    /// exit (0) is for a stop on purpose only: the box turned off or stopped until it next starts,
    /// launchd or you quitting it, another copy running, or a refusal only you can clear.
    nonisolated static let renewed: Int32 = 75

    /// What tells one build of its bundle from another: its program, its Info.plist and its seal
    /// (`_CodeSignature/CodeResources`, which names every other file's hash), hashed together; nil
    /// while one is missing (a bundle being swapped in).
    nonisolated static func seal(of bundle: URL) -> Data? {
        var hash = SHA256()
        for part in ["Contents/MacOS/\(BoxHelperBundle.name)", "Contents/Info.plist", "Contents/_CodeSignature/CodeResources"] {
            guard let data = try? Data(contentsOf: bundle.appending(path: part)) else { return nil }
            hash.update(data: data)
        }
        return Data(hash.finalize())
    }

    /// Whether a new build of its bundle is in place now, no update being under way (one under way
    /// may yet put the one before back).
    var renewedInPlace: Bool {
        guard !FileManager.default.fileExists(atPath: run.appending(path: ".updating").path(percentEncoded: false)),
              let now = Self.seal(of: Bundle.main.bundleURL), let sealAtStart else { return false }
        return now != sealAtStart
    }

    init(home: URL, host: BoxHelperHost?, environment: [String: String]) {
        self.home = home
        self.host = host
        self.environment = environment
    }

    var run: URL { home.appending(path: "run") }
    var start: URL { home.appending(path: "bin/kuvo-start") }

    // MARK: Entry

    /// `Kuvo Helper [keep] [--home <box>]`: runs the box until launchd stops it, or the box is
    /// turned off (`kuvo-start off`). `keys check|uncopy|back [--app <Kuvo Code.app>]`: one of the
    /// Keychain's steps a box's move owes it (`KeychainMove`), said in JSON; 0 once done.
    /// `keys readable`: whether this build can read the box's items, for an update's trial: 0 it can,
    /// 1 some are refused, 3 the Keychain is locked. It changes nothing.
    public nonisolated static func main(_ arguments: [String]) -> Never {
        HostKeychain.neverAsk()
        signal(SIGPIPE, SIG_IGN)
        var words = Array(arguments.dropFirst())
        func option(_ name: String) -> String? {
            guard let index = words.firstIndex(of: name), index + 1 < words.count else { return nil }
            defer { words.removeSubrange(index...(index + 1)) }
            return words[index + 1]
        }
        let given = option("--home")
        #if DEBUG
        // Tests alone: AppKit's run loop, as its own build runs, with no item in your menu bar.
        let appLoop = words.contains("--test-app-loop")
        words.removeAll { $0 == "--test-app-loop" }
        // SIGTERM as System Settings' quit, which only it can send.
        termReturns = words.contains("--test-quit-returns")
        words.removeAll { $0 == "--test-quit-returns" }
        if let every = option("--test-look-every").flatMap(Double.init), every > 0 { lookEvery = every }
        #endif
        let appBundle = option("--app")
        let watching = words.first == "watch-machine"
        let machine = words.first == "keep-machine" || watching
        var keychain = HostKeychain()
        #if DEBUG
        // Tests alone: a keychain file of their own.
        // (Or in its environment, where a test's keeper runs it.)
        let own = ProcessInfo.processInfo.environment
        if let file = option("--test-keychain") ?? own["KUVO_TEST_KEYCHAIN"],
           let password = option("--test-keychain-password") ?? own["KUVO_TEST_KEYCHAIN_PASSWORD"] { keychain = HostKeychain(testFile: file, password: password) }
        // Nor does a test's build ask macOS what it's allowed: the test says (`screen-recording,accessibility`;
        // nothing unless said), or a file of its own does, read again at each ask (`--test-permissions-file`).
        // (Read once, as this process starts: as macOS answers once for each process.)
        let saidFile = option("--test-permissions-file")
        let saidHere = option("--test-permissions") ?? ""
        let saidOnce = Set((saidFile.map { (try? String(contentsOfFile: $0, encoding: .utf8)) ?? "" } ?? saidHere).split(whereSeparator: { $0 == "," || $0.isWhitespace }).map(String.init))
        let inThisProcess: @Sendable () -> Permissions = { Permissions(screenRecording: saidOnce.contains("screen-recording"), accessibility: saidOnce.contains("accessibility"), fullDiskAccess: saidOnce.contains("full-disk-access")) }
        // Nor does it ask macOS for one: what it would have asked is noted, a line each.
        let askedFile = option("--test-asks-file")
        let asks: @Sendable (Permissions.Kind) async -> Void = { kind in
            guard let askedFile, let file = fopen(askedFile, "a") else { return }
            fputs(kind.rawValue + "\n", file)
            fclose(file)
        }
        #else
        let inThisProcess: @Sendable () -> Permissions = { Permissions.asMacOSSays }
        let asks: @Sendable (Permissions.Kind) async -> Void = { await Permissions.ask($0) }
        #endif
        // `permissions`: what macOS allows this program, asked by this process, which has never asked
        // before (macOS answers Screen Recording once for each process: `Permissions.afresh`).
        // `permissions request`: and has macOS list it for Screen Recording (`Permissions.ask`).
        if words.first == "permissions" {
            #if DEBUG
            if let saidFile, !FileManager.default.fileExists(atPath: saidFile) { exit(1) }
            #else
            if words.last == "request" { _ = CGRequestScreenCaptureAccess() }
            #endif
            say(inThisProcess().said)
            exit(0)
        }
        #if DEBUG
        // (A debug build is the tests' alone, and never reaches your login keychain: the release's is
        // built by scripts/build-helper.sh.)
        guard machine || keychain.isTests else { fail("A test build of \(BoxHelperBundle.name) reads only a test's keychain: --test-keychain <file> --test-keychain-password <password>.") }
        // (Asked afresh, as the release's is, where the test's file says.)
        let allowed: @Sendable () async -> Permissions?
        if let saidFile {
            allowed = { await Permissions.afresh(["--test-permissions-file", saidFile]) }
        } else {
            allowed = { inThisProcess() }
        }
        #endif
        // (launchd's `open` adds a process serial number for an app it opens.)
        words.removeAll { $0.hasPrefix("-psn_") }
        guard let prefix = Bundle.main.bundleIdentifier, let app = BoxHelperBundle.appID(ofHelper: prefix) else {
            fail("\(BoxHelperBundle.name) runs from its bundle, whose ID is Kuvo Code’s with .box after it.")
        }
        let command = words.first ?? "keep"
        #if DEBUG
        let pinned = false
        #else
        let pinned = true
        let allowed: @Sendable () async -> Permissions? = { await Permissions.afresh() }
        #endif
        let home: URL
        switch box(given: given, bundle: Bundle.main.bundleURL, accountHome: accountHome(), pinned: pinned, keeping: command == "keep" || machine) {
        case .success(let found): home = found
        case .failure(let refused):
            // (Kept by launchd, a box it won't run ends cleanly: it isn't started again and again.)
            if command == "keep" || machine {
                log.error("\(refused.why, privacy: .public)")
                FileHandle.standardError.write(Data((refused.why + "\n").utf8))
                exit(0)
            }
            fail(refused.why)
        }
        switch command {
        case "keep", "keep-machine", "watch-machine":
            guard words.count <= 1 else { fail("Specify only one keeper mode.") }
            // Opened by itself, without its launch job's words: System Settings' Quit & Reopen, or you.
            if words.isEmpty, given == nil || !pinned, handsOver() { exit(0) }
            // In the menu bar (`MenuBarItem`), while it keeps the box: its own build always; the
            // tests' never in your menu bar (`--test-app-loop`: AppKit's run loop, without the item).
            #if DEBUG
            let (loop, drawn) = (appLoop, false)
            #else
            let (loop, drawn) = (true, true)
            #endif
            let helper = MainActor.assumeIsolated { keep(home: home, keychain: keychain, prefix: prefix, app: app, machine: machine, watching: watching, allowed: allowed, asks: asks) }
            guard loop else { dispatchMain() }
            MainActor.assumeIsolated {
                let application = NSApplication.shared
                application.setActivationPolicy(.accessory)
                // Quit as AppKit has it (Activity Monitor, logging out): everything it started is
                // told to stop first, as SIGTERM does, never an exit that leaves the box running.
                HelperApp.shared = HelperApp(helper: helper)
                application.delegate = HelperApp.shared
                if drawn && !machine { MenuBarItem.shared = MenuBarItem(helper: helper, app: app) }
                application.run()
            }
            exit(0)
        case "keys" where words.count == 2:
            let move = KeychainMove(keychain: keychain, home: home, app: app, helper: prefix)
            // What changes the box's keys never runs beside the helper keeping it (its lock), whose
            // host interface may be changing them meanwhile.
            // (`check` and `readable` only read: a trial asks while its own Helper runs.)
            if !["check", "readable"].contains(words[1]) {
                let run = home.appending(path: "run")
                try? FileManager.default.createDirectory(at: run, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
                let lock = open(run.appending(path: "helper.lock").path(percentEncoded: false), O_CREAT | O_RDWR | O_CLOEXEC, 0o600)
                guard lock >= 0, flock(lock, LOCK_EX | LOCK_NB) == 0 else { fail("\(BoxHelperBundle.name) is running this box: it’s stopped first.") }
            }
            do {
                switch words[1] {
                case "check":
                    let unreadable = try move.unreadable()
                    say(["unreadable": unreadable])
                    exit(unreadable.isEmpty ? 0 : 1)
                case "readable":
                    let (locked, refused) = move.readable()
                    say(["locked": locked, "refused": refused.mapValues(Int.init)])
                    exit(locked ? 3 : refused.isEmpty ? 0 : 1)
                case "uncopy":
                    try move.uncopy()
                case "clear":
                    let cleared = try move.clearLeftovers()
                    say(["aside": cleared.aside, "setAside": cleared.setAside, "kept": cleared.kept])
                    exit(0)
                case "back":
                    // Kuvo Code itself is given every key: never one signed ad hoc (anything could be),
                    // but in the tests' own build.
                    #if DEBUG
                    let adHoc = true
                    #else
                    let adHoc = false
                    #endif
                    guard let appBundle, appBundle.hasPrefix("/"), BoxHelperBundle.isKuvoCode(URL(filePath: appBundle), identifier: app, adHoc: adHoc) else {
                        fail("Moving back needs Kuvo Code itself, signed by its team: --app <its bundle>.")
                    }
                    try move.back(trusting: URL(filePath: appBundle))
                default:
                    fail("Usage: \(BoxHelperBundle.name) keys check|readable|uncopy|clear|back")
                }
                say([:])
                exit(0)
            } catch {
                fail(error.localizedDescription)
            }
        default:
            fail("Usage: \(BoxHelperBundle.name) [keep|keep-machine|watch-machine] [--home <box>] | keys check|readable|uncopy|clear|back [--app <Kuvo Code.app>] | permissions")
        }
    }

    struct Refused: Error, Equatable {
        let why: String
    }

    /// Your account's own home folder, as the system has it (never `$HOME`, which whatever starts
    /// it sets).
    nonisolated static func accountHome() -> URL? {
        guard let entry = getpwuid(getuid()), let directory = entry.pointee.pw_dir else { return nil }
        return URL(filePath: String(cString: directory))
    }

    /// The box this helper runs or changes the keys of. Its own build (`pinned`) only ever your
    /// account's `~/.kuvo-code` (`--home` may only name that), and keeps it only from the bundle
    /// installed there (`keeping`): a copy anywhere else, or a folder of anyone's making, would
    /// otherwise be handed the vault's secrets and serve your keys. The tests' build takes the box
    /// it's given. Either way the box and its `bin` are yours alone to change (not anyone else's,
    /// nor open to others' writes).
    nonisolated static func box(given: String?, bundle: URL, accountHome: URL?, pinned: Bool, keeping: Bool) -> Result<URL, Refused> {
        // (Where it really is, links and all, as the kernel says; as written where it isn't there.)
        func place(_ url: URL) -> String {
            let path = url.standardizedFileURL.path(percentEncoded: false)
            guard let real = realpath(path, nil) else { return path.hasSuffix("/") && path.count > 1 ? String(path.dropLast()) : path }
            defer { free(real) }
            return String(cString: real)
        }
        let home: URL
        if pinned {
            guard let accountHome else { return .failure(Refused(why: "Your home folder can’t be found.")) }
            home = accountHome.appending(path: BoxHelperBundle.homeFolder)
            if let given, place(URL(filePath: given)) != place(home) {
                return .failure(Refused(why: "\(BoxHelperBundle.name) runs only this Mac’s box, \(home.path(percentEncoded: false))."))
            }
            if keeping, place(bundle) != place(BoxHelperBundle.installed(in: home)) {
                return .failure(Refused(why: "\(BoxHelperBundle.name) runs this Mac’s box only from its place in it, \(BoxHelperBundle.installed(in: home).path(percentEncoded: false))."))
            }
        } else {
            guard let given, given.hasPrefix("/") else { return .failure(Refused(why: "Say which box: --home <its folder>.")) }
            home = URL(filePath: given)
        }
        // (Its `bin` too, where its keeper is: there by the time it's kept, maybe not yet as a move
        // copies its keys.)
        // (Each where it really is, links followed; its keeper too, which is given what it starts with.)
        for folder in [home, home.appending(path: "bin"), home.appending(path: "bin/kuvo-start")] {
            guard let attributes = try? FileManager.default.attributesOfItem(atPath: place(folder)) else {
                if folder != home, !keeping { continue }
                return .failure(Refused(why: "There’s no box at \(home.path(percentEncoded: false))."))
            }
            let owner = (attributes[.ownerAccountID] as? NSNumber)?.uint32Value
            let mode = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0o777
            guard owner == getuid(), mode & 0o022 == 0 else {
                return .failure(Refused(why: "\(folder.path(percentEncoded: false)) can be changed by someone other than you, so \(BoxHelperBundle.name) doesn’t run it."))
            }
        }
        return .success(home)
    }

    private nonisolated static func say(_ answer: [String: Any]) {
        let data = (try? JSONSerialization.data(withJSONObject: answer, options: [.sortedKeys])) ?? Data("{}".utf8)
        FileHandle.standardOutput.write(data + Data("\n".utf8))
    }

    private nonisolated static func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data((message + "\n").utf8))
        log.error("\(message, privacy: .public)")
        exit(2)
    }

    /// Has launchd start the helper in its launch job, and says whether it runs there now, for one
    /// opened outside it: that one wouldn't be started again after it ends (a crash, a new build of
    /// it). Where launchd doesn't run the job (Login Items has it off), this one keeps the box.
    private nonisolated static func handsOver() -> Bool {
        let own = ProcessInfo.processInfo.environment
        guard own["XPC_SERVICE_NAME"] != HelperJob.label else { return false }
        #if DEBUG
        guard let tools = own["KUVO_TEST_UNINSTALL_TOOLS"], HelperJob.runs(launchctl: tools + "/launchctl") else { return false }
        #else
        guard HelperJob.runs() else { return false }
        #endif
        log.notice("Opened outside its launch job: launchd runs it there instead")
        return true
    }

    /// The box kept, in this process, for as long as it runs.
    @discardableResult
    private static func keep(home: URL, keychain: HostKeychain, prefix: String, app: String, machine: Bool, watching: Bool, allowed: @escaping @Sendable () async -> Permissions?, asks: @escaping @Sendable (Permissions.Kind) async -> Void) -> BoxHelper {
        let run = home.appending(path: "run")
        try? FileManager.default.createDirectory(at: run, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        // One at a time: one opened while launchd's runs goes at once, and cleanly.
        let lock = open(run.appending(path: "helper.lock").path(percentEncoded: false), O_CREAT | O_RDWR | O_CLOEXEC, 0o600)
        guard lock >= 0, flock(lock, LOCK_EX | LOCK_NB) == 0 else {
            log.info("Another Kuvo Helper runs this box already")
            exit(0)
        }
        // Nothing starts from a helper changed since it was signed (what it runs as is what macOS
        // and your Keychain trust).
        guard CodeSeal.isSealed(Bundle.main.bundleURL) else {
            let why = "\(BoxHelperBundle.name) was changed since it was installed, so this Mac’s box didn’t start. Open Kuvo Code to put it back."
            try? PrivateFile.write(Data(why.utf8), to: run.appending(path: "helper-trouble"))
            log.error("\(why, privacy: .public)")
            // (Exiting cleanly: launchd doesn't start it again and again.)
            exit(0)
        }
        // Nor while a move of the box is unfinished, or its keys are half moved: the old box may
        // start too, with the same keys (two boxes as one), and the app's keeper finishes it.
        let kind = (try? String(contentsOf: home.appending(path: "box/kind"), encoding: .utf8))?.trimmingCharacters(in: .whitespacesAndNewlines)
        if machine && !(kind == "machine" || kind == nil) {
            log.error("Machine keeper mode requires a machine box")
            exit(0)
        }
        if !machine, let why = unsettled(home: home, keychain: keychain, prefix: prefix, app: app) {
            try? PrivateFile.write(Data(why.utf8), to: run.appending(path: "helper-trouble"))
            log.notice("\(why, privacy: .public)")
            exit(0)
        }
        // Its keeper names its box from HOME (`K="$HOME/<name>"`): only one that names this very
        // box, run with HOME the folder around it, so another box is never what runs.
        guard ownKeeper(of: home) else {
            let why = "This Mac’s box’s keeper isn’t its own, so \(BoxHelperBundle.name) didn’t start it."
            try? PrivateFile.write(Data(why.utf8), to: run.appending(path: "helper-trouble"))
            log.error("\(why, privacy: .public)")
            exit(0)
        }
        try? FileManager.default.removeItem(at: run.appending(path: "helper-trouble"))
        var environment = childEnvironment(ProcessInfo.processInfo.environment)
        environment["HOME"] = Self.homeAround(home)
        if machine { environment["KUVO_MACHINE_HELPER_PID"] = String(getpid()) }
        let host = machine ? nil : BoxHelperHost(home: home, keychain: keychain, prefix: prefix, app: app)
        let helper = BoxHelper(home: home, host: host, environment: environment)
        helper.allowed = allowed
        helper.asks = asks
        helper.begin(watching: watching)
        return helper
    }

    /// The folder around the box, as its children's HOME: written as a shell writes it, with no slash
    /// at its end ("/Users/you", never "/Users/you/"), so the box's keeper starts its engine as
    /// "/Users/you/.kuvo-code/engine/…", the path anything else that stops it looks for.
    nonisolated static func homeAround(_ box: URL) -> String {
        let folder = box.deletingLastPathComponent().standardizedFileURL.path(percentEncoded: false)
        return folder.count > 1 && folder.hasSuffix("/") ? String(folder.dropLast()) : folder
    }

    /// Why the box shouldn't run now, or nil: a move of it under way (its journal not done), or its
    /// keys copied by a move that hasn't finished (`copying`, `returning`; `copied` before the move
    /// cleared the old place).
    nonisolated static func unsettled(home: URL, keychain: HostKeychain, prefix: String, app: String) -> String? {
        let folder = home.appending(path: "updates/rehome")
        func object(_ name: String) -> [String: Any]? {
            guard let data = try? Data(contentsOf: folder.appending(path: name)) else { return nil }
            return (try? JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? ["unreadable": true]
        }
        if let journal = object("journal.json"), journal["step"] as? String != "done" {
            return "This Mac’s box is moving: Kuvo Helper starts it once the move’s finished."
        }
        let journal: KeychainMove.Journal?
        do {
            journal = try KeychainMove(keychain: keychain, home: home, app: app, helper: prefix).journal()
        } catch {
            return error.localizedDescription
        }
        guard let journal else { return nil }
        let moved = KeychainMove(keychain: keychain, home: home, app: app, helper: prefix).moveIsDone
        switch journal.state {
        case .settled: return nil
        case .copied, .settling: return moved ? nil : "This Mac’s box’s keys are copied for a move that didn’t finish: Kuvo Code finishes it."
        case .copying, .returning: return "This Mac’s box’s keys are moving: Kuvo Code finishes that first."
        }
    }

    /// Whether the box's keeper names this very box (`K="$HOME/<its folder's name>"`).
    nonisolated static func ownKeeper(of home: URL) -> Bool {
        guard let text = try? String(contentsOf: home.appending(path: "bin/kuvo-start"), encoding: .utf8),
              let named = text.firstMatch(of: /(?m)^K="\$HOME\/([^"\/]+)"/)?.1 else { return false }
        return String(named) == home.lastPathComponent
    }

    /// What its children start with: a shell's few, from its own (launchd's, or a test's), and the
    /// socket of the SSH agent macOS runs for you (launchd's `SSH_AUTH_SOCK`), which Kuvo Code
    /// 0.7's app had and handed on: `git push` over SSH and adding a computer from this Mac use the
    /// keys you added to it, as in your Terminal.
    nonisolated static func childEnvironment(_ own: [String: String]) -> [String: String] {
        var environment = own.filter { ["HOME", "USER", "LOGNAME", "TMPDIR", "SHELL", "LANG", "PATH", "SSH_AUTH_SOCK"].contains($0.key) }
        if environment["PATH"]?.isEmpty ?? true { environment["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin" }
        return environment
    }

    // MARK: Running

    /// Started: its host interface, `serve`, and the keeper; then it looks after them.
    func begin(watching: Bool = false) {
        signal(SIGTERM, SIG_IGN)
        signal(SIGINT, SIG_IGN)
        for number in [SIGTERM, SIGINT] {
            let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
            source.setEventHandler { @Sendable in Task { @MainActor in Self.termReturns ? self.finishReturning() : self.finish(0) } }
            source.resume()
            signals.append(source)
        }
        if host == nil {
            if !watching { startKeeper() }
            looking = Task { await look() }
            return
        }
        host?.failed = { [weak self] in Task { @MainActor in await self?.startHost() } }
        // (Asked by the box as a client asks it: what macOS allows it then, not ten seconds ago.)
        host?.permissionsNow = { [weak self] in await self?.notePermissions() }
        host?.askPermission = asks
        Task {
            await notePermissions()
            await startHost()
            startKeeper()
            startServe()
            looking = Task { await look() }
        }
    }

    /// Its host interface, started (again): tried every so often until it does.
    private func startHost() async {
        guard let host else { return }
        var wait = 1.0
        while !finishing {
            do {
                try await host.start()
                return
            } catch {
                log.error("The box's host interface didn't start: \(error.localizedDescription, privacy: .public)")
                try? await Task.sleep(for: .seconds(wait))
                wait = min(wait * 2, 60)
            }
        }
    }

    /// Whether the box was turned off for good (`kuvo-start off`, uninstalling).
    var isOff: Bool { FileManager.default.fileExists(atPath: run.appending(path: "off").path(percentEncoded: false)) }

    /// Whether Kuvo on this Mac was stopped until it next starts while this helper ran (Stop Kuvo on
    /// this Mac: `kuvo-start pause`, `run/paused`). A mark from before this helper started was for
    /// the one before it: this start is the next one (its keeper takes the mark away).
    var isPaused: Bool {
        let file = run.appending(path: "paused").path(percentEncoded: false)
        guard let made = (try? FileManager.default.attributesOfItem(atPath: file))?[.modificationDate] as? Date else { return false }
        // (The file system's clock to the second, on some: a second's grace.)
        return made.addingTimeInterval(1) >= startedAt
    }

    /// Whether everything it runs goes, and it with it: turned off, or stopped until it next starts.
    var goes: Bool { isOff || isPaused }

    private func startKeeper() {
        guard !finishing else { return }
        // (In a session of its own, as `kuvo-start` starts its keeper: `off` ends it with what it's at.)
        keeper = Child.spawn("/bin/sh", [start.path(percentEncoded: false), "keep"], environment: environment, directory: home, session: true,
                             previous: keeper) { [weak self] child in self?.ended(child) }
        if keeper == nil { again(startKeeper) }
    }

    /// One that couldn't be started at all, tried again in half a minute.
    private func again(_ start: @escaping () -> Void) {
        Task {
            try? await Task.sleep(for: .seconds(30))
            if !finishing { start() }
        }
    }

    private func startServe() {
        guard !finishing, !goes, let host else { return }
        serveWaitsForKeychain = host.isLocked
        guard !serveWaitsForKeychain else {
            return log.notice("The Keychain is locked: the box's server starts once it's unlocked")
        }
        let (fileKey, retry) = host.vaultFileKey()
        serveLacksFileKey = fileKey == nil && retry
        let password = HostProof.secret()
        servePassword = password
        // COMPAT(beta.30 helper-handover): [review 2027-03-11] `renews` (and `KuvoHelperRenews` in its Info.plist), that it leaves by itself for a new build of it put in its place (`renewed`), so the box hands over only a helper from before that, which doesn't say so. Goes once no box is from before beta.31.
        var secrets: [String: Any] = ["formatVersion": 1, "password": password, "hostVaultSecret": host.vaultSecret, "renews": true]
        if let fileKey { secrets["vaultFileKey"] = fileKey }
        let first = ((try? JSONSerialization.data(withJSONObject: secrets)) ?? Data()) + Data("\n".utf8)
        serve = Child.spawn("/bin/sh", [start.path(percentEncoded: false), "serve", "--resident"], environment: environment, directory: home, session: false,
                            input: first, previous: serve) { [weak self] child in self?.ended(child) }
        if serve == nil { again(startServe) }
    }

    /// One of its children ended: started again after a wait that grows while it keeps ending soon
    /// after it started, unless the box was turned off, when everything goes.
    private func ended(_ child: Child) {
        guard !finishing else { return }
        if goes {
            log.notice("This Mac's box was turned off or stopped: Kuvo Helper goes too")
            return finish(0)
        }
        let wait = child.nextWait()
        log.info("\(child === self.keeper ? "kuvo-start keep" : "serve", privacy: .public) ended (\(child.status)): started again in \(wait) s")
        Task {
            try? await Task.sleep(for: .seconds(wait))
            guard !finishing else { return }
            if child === keeper { startKeeper() } else if child === serve { startServe() }
        }
    }

    /// Whether SIGTERM is taken for System Settings' quit: a test's build alone.
    nonisolated(unsafe) static var termReturns = false

    /// How often it looks (a test's build as often as it says: `--test-look-every <seconds>`).
    nonisolated(unsafe) static var lookEvery: Double = 10

    /// Every ten seconds: macOS asking you something noted for the box, and `serve` started once the
    /// Keychain is unlocked, or again once the vault's file key it lacked can be read; every minute, what macOS allows it (which
    /// the box also asks for as a client asks: `BoxHelperHost`'s `/permissions`).
    private func look() async {
        var round = 0
        while !finishing, !Task.isCancelled {
            noteAsking(asking())
            // (And at once where the note's gone: whatever took it away, the box hears again.)
            if host == nil || round % 6 == 0 || !FileManager.default.fileExists(atPath: permissionsFile.path(percentEncoded: false)) { await notePermissions() }
            round += 1
            if serveLacksFileKey, let serve, serve.isRunning, host?.vaultFileKey().key != nil {
                log.info("The vault's key can be read now: the box's server starts again with it")
                serve.planned = true
                serve.terminate()
            }
            if serveWaitsForKeychain, host?.isLocked == false {
                log.notice("The Keychain is unlocked: the box's server starts")
                startServe()
            }
            if goes, keeper?.isRunning != true { return finish(0) }
            // A new build of it put in its place (an update): it goes, what it started with it (the
            // engine and the coding agents' bridge run on, detached), for launchd to start the new.
            if renewedInPlace {
                log.notice("A new Kuvo Helper is in place: this one goes, for launchd to start it")
                return finish(Self.renewed)
            }
            try? await Task.sleep(for: .seconds(host == nil ? min(Self.lookEvery, 5) : Self.lookEvery))
        }
    }

    func noteAsking(_ open: Bool) {
        let file = run.appending(path: ".system-asking")
        guard open != FileManager.default.fileExists(atPath: file.path(percentEncoded: false)) else { return }
        if open { FileManager.default.createFile(atPath: file.path(percentEncoded: false), contents: nil) } else { try? FileManager.default.removeItem(at: file) }
    }

    var permissionsFile: URL { run.appending(path: "permissions.json") }

    /// What macOS allows this program, written for the box when it changes (and first): facts only,
    /// with this process's number and when it started (in seconds, as the kernel has it), so the
    /// box can tell a record left by one that's gone, whoever has its number now.
    func notePermissions() async {
        if let nextLook { return await nextLook.value }
        let before = lastLook
        let look = Task { @MainActor [weak self] in
            await before?.value
            // (Begun: an ask from here on looks again after it.)
            self?.nextLook = nil
            await self?.lookAtPermissions()
        }
        nextLook = look
        lastLook = look
        await look.value
    }

    private func lookAtPermissions() async {
        let now = await allowed()
        guard !finishing else { return }
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(getpid(), PROC_PIDTBSDINFO, 0, &info, size) == size else { return }
        var record = now?.said ?? [:]
        record["v"] = 1
        record["pid"] = Int(getpid())
        record["started"] = Int(info.pbi_start_tvsec)
        record["observedAt"] = Int(Date().timeIntervalSince1970 * 1000)
        if let data = try? JSONSerialization.data(withJSONObject: record, options: [.sortedKeys]) {
            try? PrivateFile.write(data, to: permissionsFile)
        }
    }

    /// Everything it started, told to stop (`serve` by its stdin closing, the keeper by SIGTERM: the
    /// engine, link and bridge, detached, go on for the next keeper to take over); its record taken
    /// away, and gone. `returns`: it's opened again at once, so the box is told first, and hands its
    /// agents over to the next instead of stopping them.
    func finish(_ status: Int32, returns: Bool = false) {
        guard !finishing else { return }
        finishing = true
        looking?.cancel()
        if returns { serve?.say(#"{"returns":true}"# + "\n") }
        serve?.terminate()
        keeper?.terminate()
        host?.stop()
        noteAsking(false)
        try? FileManager.default.removeItem(at: permissionsFile)
        let children = [serve, keeper].compactMap { $0 }
        Task {
            // A few seconds for them to go, then SIGTERM, and a second after that, SIGKILL.
            for _ in 0..<30 where children.contains(where: \.isRunning) { try? await Task.sleep(for: .milliseconds(100)) }
            for child in children { child.signal(SIGTERM) }
            for _ in 0..<10 where children.contains(where: \.isRunning) { try? await Task.sleep(for: .milliseconds(100)) }
            for child in children { child.signal(SIGKILL) }
            exits(status)
        }
    }

    /// Quit to be opened again (`HelperApp.returns`): launchd starts it too, whether or not macOS does.
    func finishReturning() { finish(Self.renewed, returns: true) }

    /// Whether macOS shows a question now (its UserNotificationCenter's window).
    nonisolated static var systemPromptOpen: Bool {
        let windows = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? []
        return windows.contains { $0[kCGWindowOwnerName as String] as? String == "UserNotificationCenter" }
    }
}

/// The helper as an app to AppKit: Quit (an Apple Event, as Activity Monitor and logging out send)
/// goes as SIGTERM does (`finish`), which exits once what it started has stopped.
@MainActor
final class HelperApp: NSObject, NSApplicationDelegate {
    static var shared: HelperApp?
    let helper: BoxHelper

    init(helper: BoxHelper) {
        self.helper = helper
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if Self.returns(after: NSAppleEventManager.shared().currentAppleEvent) { helper.finishReturning() } else { helper.finish(0) }
        return .terminateLater
    }

    static func isSystemSettings(_ id: String?) -> Bool {
        id == "com.apple.systempreferences" || id == "com.apple.settings.PrivacySecurity.extension"
    }

    /// Whether `quit` is System Settings', which quits a program only to open it again, with what you
    /// just allowed it. (It gives logging out as its reason; a real one comes from loginwindow.)
    static func returns(after quit: NSAppleEventDescriptor?) -> Bool {
        guard let quit, let pid = quit.attributeDescriptor(forKeyword: AEKeyword(keySenderPIDAttr))?.int32Value else { return false }
        let id = NSRunningApplication(processIdentifier: pid)?.bundleIdentifier
        log.notice("Asked to quit by \(id ?? "process \(pid)", privacy: .public)")
        return isSystemSettings(id)
    }
}

/// What macOS allows the helper (and so everything the box runs under it), where macOS can be asked
/// without prompting: Screen Recording, Accessibility and Full Disk Access.
struct Permissions: Equatable, Sendable {
    var screenRecording: Bool
    var accessibility: Bool
    var fullDiskAccess: Bool?

    /// As macOS says of this process now. Neither call asks you anything. (macOS answers Screen
    /// Recording once for each process, and keeps to that answer however it changes after: only
    /// a process that never asked before hears the change.)
    nonisolated static var asMacOSSays: Permissions {
        Permissions(screenRecording: CGPreflightScreenCaptureAccess(), accessibility: AXIsProcessTrusted(),
                    fullDiskAccess: canReadPrivacyDatabase)
    }

    /// Full Disk Access protects the system TCC database. Probe a read without querying it.
    /// The older per-user database is a fallback if the system database is missing.
    private nonisolated static var canReadPrivacyDatabase: Bool? {
        let relative = "Library/Application Support/com.apple.TCC/TCC.db"
        var descriptor = Darwin.open("/" + relative, O_RDONLY | O_CLOEXEC)
        if descriptor < 0, errno == ENOENT, let home = BoxHelper.accountHome() {
            descriptor = Darwin.open(home.appending(path: relative).path(percentEncoded: false), O_RDONLY | O_CLOEXEC)
        }
        guard descriptor >= 0 else { return errno == EPERM ? false : nil }
        defer { Darwin.close(descriptor) }
        var byte: UInt8 = 0
        return Darwin.read(descriptor, &byte, 1) == 1 ? true : nil
    }

    /// One of them, by the name the box has for it.
    enum Kind: String, Sendable { case screenRecording, accessibility, fullDiskAccess }

    /// Asks macOS for one: it lists in System Settings only a program that asked. For Screen Recording
    /// that's the moment it shows you its own question, and it hears only a process's first
    /// request, so a new process asks. It shows one question at a time, and one still open keeps the
    /// next (and its row) from coming: so none is asked for Accessibility where macOS lists a program
    /// that only looked. Full Disk Access has no question. Nothing waits for your answer.
    nonisolated static func ask(_ kind: Kind) async {
        switch kind {
        case .screenRecording: _ = await afresh(["request"])
        case .accessibility:
            if #available(macOS 27, *) {
                _ = await afresh()
            } else {
                // (`kAXTrustedCheckOptionPrompt`, which Swift 6 takes for a changing global.)
                _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
            }
        case .fullDiskAccess: _ = canReadPrivacyDatabase
        }
    }

    /// As said in JSON (`permissions`).
    var said: [String: Any] { ["screenRecording": screenRecording, "accessibility": accessibility, "fullDiskAccess": fullDiskAccess.map { $0 as Any } ?? NSNull()] }

    /// As macOS says of this program now, asked by a process of its own that never asked before
    /// (`Kuvo Helper permissions`, its own child, so macOS asks about the same program): what you
    /// switched on in System Settings since the helper started is seen without starting it again.
    /// Nil where that process couldn't say (within five seconds). Nothing waits on a thread for it.
    nonisolated static func afresh(_ more: [String] = []) async -> Permissions? {
        guard let program = Bundle.main.executableURL else { return nil }
        let process = Process()
        process.executableURL = program
        process.arguments = ["permissions"] + more
        process.environment = ["PATH": "/usr/bin:/bin:/usr/sbin:/sbin"]
        process.standardInput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        let output = Pipe()
        process.standardOutput = output
        return await withCheckedContinuation { continuation in
            let answered = OSAllocatedUnfairLock(initialState: false)
            let answer: @Sendable (Permissions?) -> Void = { value in
                if answered.withLock({ was in defer { was = true }; return !was }) { continuation.resume(returning: value) }
            }
            process.terminationHandler = { ended in
                // (A line of a few dozen bytes, all there once it has ended; it leaves nothing running.)
                let data = output.fileHandleForReading.readDataToEndOfFile()
                guard ended.terminationStatus == 0, let said = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                      let screenRecording = said["screenRecording"] as? Bool, let accessibility = said["accessibility"] as? Bool else { return answer(nil) }
                answer(Permissions(screenRecording: screenRecording, accessibility: accessibility, fullDiskAccess: said["fullDiskAccess"] as? Bool))
            }
            do { try process.run() } catch { return answer(nil) }
            // No answer at five seconds (still running, or its output held open by something else):
            // none, so nothing waits on it for good; one still running told to stop, and a moment
            // later, made to.
            DispatchQueue.global().asyncAfter(deadline: .now() + 5) {
                answer(nil)
                guard process.isRunning else { return }
                process.terminate()
                DispatchQueue.global().asyncAfter(deadline: .now() + 2) { if process.isRunning { kill(process.processIdentifier, SIGKILL) } }
            }
        }
    }
}

/// A process the helper started and watches: its end told once (`ended`), on the main actor.
@MainActor
final class Child {
    let pid: pid_t
    private(set) var status: Int32 = 0
    private(set) var isRunning = true
    private var input: Int32 = -1
    private var source: DispatchSourceProcess?
    let started = ContinuousClock.now
    /// When it ended (its run, not the wait before the next).
    private(set) var endedAt: ContinuousClock.Instant?
    /// How many times in a row it ended soon after it started.
    var failures = 0

    /// Ended because the helper asked it to (started again at once, not counted as failing).
    var planned = false
    /// Whether it ran under ten minutes before it ended, by itself.
    var endedSoon: Bool { !planned && (endedAt.map { started.duration(to: $0) < .seconds(600) } ?? false) }

    private init(pid: pid_t) {
        self.pid = pid
    }

    /// `executable` started with `arguments`, its stdin `input` (kept open after it, for as long as
    /// it runs) or nothing, its output nowhere; `session`: in a session of its own.
    static func spawn(_ executable: String, _ arguments: [String], environment: [String: String], directory: URL, session: Bool,
                      input: Data? = nil, previous: Child? = nil, ended: @escaping @MainActor (Child) -> Void) -> Child? {
        var pipe: [Int32] = [-1, -1]
        if input != nil {
            guard Darwin.pipe(&pipe) == 0 else { return nil }
            // (Neither end for anything else started meanwhile: only this child's stdin, given below.)
            for end in pipe { _ = fcntl(end, F_SETFD, FD_CLOEXEC) }
        }
        let null = open("/dev/null", O_RDWR | O_CLOEXEC)
        defer {
            if null >= 0 { close(null) }
            if pipe[0] >= 0 { close(pipe[0]) }
        }
        var actions: posix_spawn_file_actions_t?
        posix_spawn_file_actions_init(&actions)
        defer { posix_spawn_file_actions_destroy(&actions) }
        posix_spawn_file_actions_adddup2(&actions, input != nil ? pipe[0] : null, 0)
        posix_spawn_file_actions_adddup2(&actions, null, 1)
        posix_spawn_file_actions_adddup2(&actions, null, 2)
        let folder = directory.path(percentEncoded: false)
        if #available(macOS 26, *) {
            posix_spawn_file_actions_addchdir(&actions, folder)
        } else {
            posix_spawn_file_actions_addchdir_np(&actions, folder)
        }
        var attributes: posix_spawnattr_t?
        posix_spawnattr_init(&attributes)
        defer { posix_spawnattr_destroy(&attributes) }
        // Only the three it's given, every signal as it would be by default, none held.
        var flags = Int32(POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK)
        if session { flags |= Int32(POSIX_SPAWN_SETSID) }
        posix_spawnattr_setflags(&attributes, Int16(flags))
        var all = sigset_t()
        sigfillset(&all)
        posix_spawnattr_setsigdefault(&attributes, &all)
        var none = sigset_t()
        sigemptyset(&none)
        posix_spawnattr_setsigmask(&attributes, &none)
        let argv = ([executable] + arguments).map { strdup($0) } + [nil]
        let envp = environment.map { strdup("\($0.key)=\($0.value)") } + [nil]
        defer {
            for pointer in argv { free(pointer) }
            for pointer in envp { free(pointer) }
        }
        var pid: pid_t = 0
        let spawned = posix_spawn(&pid, executable, &actions, &attributes, argv, envp)
        guard spawned == 0 else {
            log.error("Couldn't start \(executable, privacy: .public) \(arguments.joined(separator: " "), privacy: .public): \(String(cString: strerror(spawned)), privacy: .public)")
            if pipe[1] >= 0 { close(pipe[1]) }
            return nil
        }
        let child = Child(pid: pid)
        // (The one before it ended soon after it started: one more in a row.)
        if let previous { child.failures = previous.endedSoon ? previous.failures + 1 : 0 }
        if let input {
            input.withUnsafeBytes { _ = Darwin.write(pipe[1], $0.baseAddress, $0.count) }
            child.input = pipe[1]
        }
        let source = DispatchSource.makeProcessSource(identifier: pid, eventMask: .exit, queue: .main)
        source.setEventHandler { @Sendable [weak child] in
            Task { @MainActor in
                guard let child, child.isRunning else { return }
                // (It has exited: collected now, however soon the notice came.)
                var status: Int32 = 0
                var collected: pid_t
                repeat { collected = waitpid(child.pid, &status, 0) } while collected < 0 && errno == EINTR
                guard collected == child.pid else { return }
                child.status = status
                child.isRunning = false
                child.endedAt = .now
                child.closeInput()
                child.source?.cancel()
                child.source = nil
                ended(child)
            }
        }
        child.source = source
        source.resume()
        // (Ended before its watch began: the watch never fires.)
        var status: Int32 = 0
        if waitpid(pid, &status, WNOHANG) == pid {
            child.status = status
            child.isRunning = false
            child.endedAt = .now
            child.closeInput()
            source.cancel()
            child.source = nil
            Task { @MainActor in ended(child) }
        }
        return child
    }

    /// How long before it's started again: none the first time it ends after running a while, then
    /// longer for each time in a row it ended soon after it started, up to ten minutes.
    func nextWait() -> Int {
        let tries = endedSoon ? failures + 1 : 0
        return [1, 2, 5, 15, 30, 60, 120, 300, 600][min(tries, 8)]
    }

    private func closeInput() {
        if input >= 0 { close(input) }
        input = -1
    }

    /// Told to go: one given a stdin by its stdin closing (`serve` leaves then, once what its link
    /// queued is out, and takes its record away), any other by SIGTERM.
    func terminate() {
        if input >= 0 { return closeInput() }
        signal(SIGTERM)
    }

    /// Writes to its stdin, where it was given one.
    func say(_ line: String) {
        guard input >= 0 else { return }
        _ = Data(line.utf8).withUnsafeBytes { Darwin.write(input, $0.baseAddress, $0.count) }
    }

    func signal(_ number: Int32) {
        if isRunning { Darwin.kill(pid, number) }
    }
}
#endif
