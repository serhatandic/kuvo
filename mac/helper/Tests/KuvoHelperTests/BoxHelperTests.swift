import CryptoKit
import Foundation
import Security
import Testing
@testable import KuvoHelperKit

/// Kuvo Helper, the helper a Mac's box runs under in a home of its own (#333 piece 4), as it's
/// built (`scripts/build-helper.sh`, signed ad hoc under the tests' own bundle IDs,
/// `run.kuvo.code.trial4` and `.box`) and run, in folders of the test's own:
/// - the Keychain's move: the app's items copied for the helper alone, taken away again when the
///   move goes back, the originals gone only once the copies are there, and back again;
/// - the helper keeping a box: its keeper and server started under it with the vault's secrets on
///   stdin, its host interface, keys it never makes again, the box turned off, a second one, and a
///   bundle changed since it was signed;
/// - what macOS allows it, noted for the box (the test says what: a test's build never asks macOS);
/// - `kuvo-keys`, the hand-over of the app's items as the box's move runs it, and for nothing else.
///
/// Every Keychain call goes to a keychain file the test makes (`security create-keychain`, which
/// leaves your search list as it was: `AccountUntouched` checks) and deletes; nothing reads your login keychain, and nothing here can
/// ask you anything (`HostKeychain.neverAsk`). The box's keeper (`kuvo-start`) is a stand-in;
/// launchd is never asked.
/// (Something of the tests' own bundle, to find what's built beside it.)
private final class InTheTests {}

@Suite(.serialized, AccountUntouched()) struct BoxHelperTests {
    static let app = "run.kuvo.code.trial4"
    static let helperID = "run.kuvo.code.trial4.box"
    let folder: URL
    /// The test's HOME, and the box's home in it.
    let home: URL
    var box: URL { home.appending(path: BoxHelperBundle.homeFolder) }
    var run: URL { box.appending(path: "run") }
    let keychainFile: URL
    let keychain: HostKeychain
    /// The app the test makes, with the helper built into it.
    let appBundle: URL
    var helperInApp: URL { BoxHelperBundle.bundled(in: appBundle) }

    init() throws {
        HostKeychain.neverAsk()
        folder = FileManager.default.temporaryDirectory.appending(path: "kuvo-trial4-helper-\(UUID().uuidString)").resolvingSymlinksInPath()
        home = folder.appending(path: "home")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        keychainFile = folder.appending(path: "trial4.keychain-db")
        let made = try Self.ran("/usr/bin/security", ["create-keychain", "-p", "trial4", keychainFile.path])
        guard made.status == 0 else { throw CocoaError(.fileWriteUnknown, userInfo: [NSLocalizedDescriptionKey: "security create-keychain: \(made.errors)"]) }
        keychain = HostKeychain(testFile: keychainFile.path, password: "trial4")
        appBundle = folder.appending(path: "Kuvo.app")
        do {
            try Self.makeApp(appBundle, helper: try Self.builtHelper())
        } catch {
            _ = try? Self.ran("/usr/bin/security", ["delete-keychain", keychainFile.path])
            try? FileManager.default.removeItem(at: folder)
            throw error
        }
        try FileManager.default.createDirectory(at: run, withIntermediateDirectories: true)
    }

    private func cleanUp(_ started: [Kept] = []) {
        for kept in started where kept.ended.value == nil {
            kept.process.terminate()
            until { kept.ended.value != nil }
        }
        // What a helper started (the stand-ins), by their numbers.
        for record in ["box.pid", "serve.pid"] {
            let file = record == "box.pid" ? run.appending(path: record) : home.appending(path: record)
            if let pid = Int32(text(file).trimmingCharacters(in: .whitespacesAndNewlines)), pid > 1 { kill(pid, SIGKILL) }
        }
        _ = try? Self.ran("/usr/bin/security", ["delete-keychain", keychainFile.path])
        try? FileManager.default.removeItem(at: folder)
    }

    // MARK: Making it

    /// The repository, from this file's place.
    static var repository: URL {
        URL(filePath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    }

    /// `KuvoHelper` (or `kuvo-keys`), built beside this test's bundle.
    static func builtHelper(_ name: String = "KuvoHelper") throws -> URL {
        var folder = Bundle(for: InTheTests.self).bundleURL.deletingLastPathComponent()
        while folder.path != "/" {
            let program = folder.appending(path: name)
            if FileManager.default.isExecutableFile(atPath: program.path) { return program }
            folder = folder.deletingLastPathComponent()
        }
        throw CocoaError(.fileNoSuchFile)
    }

    /// A Kuvo of the test's own (its bundle ID `app`, signed ad hoc), carrying the helper as
    /// the release's own script builds it (on its own, with `kuvo-keys` beside it, in `built`).
    static func makeApp(_ app: URL, helper: URL) throws {
        let contents = app.appending(path: "Contents")
        try FileManager.default.createDirectory(at: contents.appending(path: "MacOS"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: contents.appending(path: "Resources"), withIntermediateDirectories: true)
        let info: [String: Any] = [
            "CFBundleIdentifier": Self.app, "CFBundleName": "Kuvo", "CFBundleExecutable": "Kuvo", "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": "0.0.4", "CFBundleVersion": "4", "LSMinimumSystemVersion": "13.0",
            "NSCalendarsFullAccessUsageDescription": "The agent reads your calendar when you've turned it on.",
            "NSMicrophoneUsageDescription": "Kuvo listens while you talk.",
        ]
        try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0).write(to: contents.appending(path: "Info.plist"))
        try Data("icon".utf8).write(to: contents.appending(path: "Resources/AppIcon.icns"))
        try FileManager.default.copyItem(at: helper, to: contents.appending(path: "MacOS/Kuvo"))
        let made = app.deletingLastPathComponent().appending(path: "built")
        let built = try ran(repository.appending(path: "scripts/build-helper.sh").path, [made.path], environment: [
            "HELPER_EXECUTABLE": helper.path, "KEYS_EXECUTABLE": try builtHelper("kuvo-keys").path, "IN_APP_EXECUTABLE": try builtHelper("KuvoHelperInApp").path, "APP_ID": Self.app, "VERSION": "0.0.4", "BUILD": "4",
            "ICON": contents.appending(path: "Resources/AppIcon.icns").path, "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        ])
        guard built.status == 0 else { throw CocoaError(.fileWriteUnknown, userInfo: [NSLocalizedDescriptionKey: "build-helper.sh: \(built.errors)"]) }
        try FileManager.default.createDirectory(at: contents.appending(path: "Helpers"), withIntermediateDirectories: true)
        try FileManager.default.moveItem(at: made.appending(path: BoxHelperBundle.bundleName), to: BoxHelperBundle.bundled(in: app))
        try FileManager.default.createDirectory(at: contents.appending(path: "Library"), withIntermediateDirectories: true)
        try FileManager.default.moveItem(at: made.appending(path: "in-app").appending(path: BoxHelperBundle.bundleName), to: HelperInApp.place(in: app))
        let signed = try ran("/usr/bin/codesign", ["--force", "--sign", "-", "--identifier", Self.app, app.path])
        guard signed.status == 0 else { throw CocoaError(.fileWriteUnknown, userInfo: [NSLocalizedDescriptionKey: "codesign: \(signed.errors)"]) }
    }

    struct Ran {
        var status: Int32
        var output: String
        var errors: String
    }

    @discardableResult
    static func ran(_ program: String, _ arguments: [String], environment: [String: String]? = nil) throws -> Ran {
        let process = Process()
        process.executableURL = URL(filePath: program)
        process.arguments = arguments
        if let environment { process.environment = environment }
        let output = Pipe(), errors = Pipe()
        process.standardOutput = output
        process.standardError = errors
        process.standardInput = FileHandle.nullDevice
        // (Its end told by its handler: `waitUntilExit` can wait for good in an async test.)
        let done = DispatchSemaphore(value: 0)
        process.terminationHandler = { _ in done.signal() }
        try process.run()
        let out = output.fileHandleForReading.readDataToEndOfFile(), err = errors.fileHandleForReading.readDataToEndOfFile()
        done.wait()
        return Ran(status: process.terminationStatus, output: String(decoding: out, as: UTF8.self), errors: String(decoding: err, as: UTF8.self))
    }

    /// The helper's own arguments for this test: its box, and the test's keychain.
    private var own: [String] { ["--home", box.path, "--test-keychain", keychainFile.path, "--test-keychain-password", "trial4"] }

    /// One run of the helper `bundle` (the app's, unless said), as the app's keeper or the move
    /// runs it, to its end.
    private func helper(_ arguments: [String], bundle: URL? = nil) throws -> Ran {
        try Self.ran(BoxHelperBundle.executable(of: bundle ?? helperInApp).path, arguments + own, environment: ["HOME": home.path, "PATH": "/usr/bin:/bin"])
    }

    private var move: KeychainMove { KeychainMove(keychain: keychain, home: box, app: Self.app, helper: Self.helperID) }

    private func text(_ file: URL) -> String { (try? String(contentsOf: file, encoding: .utf8)) ?? "" }

    private func write(_ file: URL, _ text: String, executable: Bool = false) throws {
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(text.utf8).write(to: file)
        if executable { try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: file.path) }
    }

    /// `condition`, looked at until it holds (a minute at most, for a slow machine).
    private func until(_ condition: () -> Bool) {
        let end = Date().addingTimeInterval(60)
        while !condition(), Date() < end { usleep(20_000) }
    }

    // MARK: The Keychain's move

    /// What the app keeps today, as it makes them: its link's keys, an integration's key, a vault
    /// item and the vault's file key, each trusting the app (here, this test's process).
    static let linkKey = Curve25519.KeyAgreement.PrivateKey().rawRepresentation
    static let relaySecret = Data((0..<32).map { _ in UInt8.random(in: 0...255) })
    static let signingKey = Curve25519.Signing.PrivateKey().rawRepresentation

    /// (`madeBy`: the program they trust, where it isn't this test: `kuvo-keys`, which in a release
    /// is signed as the app that made them, and here, signed ad hoc, can only be named itself.)
    private func addOriginals(madeBy: URL? = nil) {
        let trusting = madeBy.map { [$0] }
        for (account, value) in [("key", Self.linkKey), ("secret", Self.relaySecret), ("sign", Self.signingKey)] {
            #expect(keychain.add("\(Self.app).phone-link", account, value, label: "Kuvo Code phone link", trusting: trusting) == errSecSuccess)
        }
        let items: [(String, String, String)] = [
            ("integrations", "KUVO_KEY_GITHUB_TOKEN", "ghp_trial4"), ("vault", "v_abcdefghij", #"{"password":"hunter2"}"#),
            ("vault", "files", #"{"key":"filekey","generations":{}}"#),
        ]
        for (service, account, value) in items {
            #expect(keychain.add("\(Self.app).\(service)", account, Data(value.utf8), label: "Kuvo Code \(service)", trusting: trusting) == errSecSuccess)
        }
    }

    private func isRefused(_ read: HostKeychain.Read) -> Bool {
        if case .refused = read { return true }
        return false
    }

    /// What the keeper and `serve` start with, from what launchd gives Kuvo Helper: a shell's few and
    /// the SSH agent's socket macOS runs for you, nothing else of its own.
    @Test func itsChildrenGetAShellsFewAndTheSSHAgentsSocket() {
        let given = BoxHelper.childEnvironment(["HOME": "/Users/me", "PATH": "/usr/bin", "SHELL": "/bin/zsh", "SSH_AUTH_SOCK": "/private/tmp/launchd/Listeners", "XPC_SERVICE_NAME": "run.kuvo.code.machine", "DYLD_INSERT_LIBRARIES": "/x"])
        #expect(given == ["HOME": "/Users/me", "PATH": "/usr/bin", "SHELL": "/bin/zsh", "SSH_AUTH_SOCK": "/private/tmp/launchd/Listeners"])
        #expect(BoxHelper.childEnvironment([:]) == ["PATH": "/usr/bin:/bin:/usr/sbin:/sbin"])
    }

    @Test func theAppsItemsAreCopiedForTheHelperAloneAndTheOriginalsStay() throws {
        defer { cleanUp() }
        addOriginals()
        #expect(try move.copy(trusting: helperInApp) == 6)
        let journal = try #require(try move.journal())
        #expect(journal.state == .copied)
        #expect(Set(journal.items.map(\.name)) == ["phone-link/key", "phone-link/secret", "phone-link/sign", "integrations/KUVO_KEY_GITHUB_TOKEN", "vault/v_abcdefghij", "vault/files"])
        // The helper reads every one, in a run of its own (the move's check).
        let check = try helper(["keys", "check"])
        #expect(check.status == 0, "\(check.errors)")
        #expect(check.output.contains(#""unreadable":[]"#))
        // The app can't: macOS would ask (it may still list them, which reads no secret).
        #expect(isRefused(keychain.read("\(Self.helperID).integrations", "KUVO_KEY_GITHUB_TOKEN")))
        #expect(keychain.items("\(Self.helperID).integrations")?.map(\.account) == ["KUVO_KEY_GITHUB_TOKEN"])
        // The app's own, as they were.
        #expect(keychain.read("\(Self.app).integrations", "KUVO_KEY_GITHUB_TOKEN") == .found(Data("ghp_trial4".utf8)))
        // The copy in the box's bin, signed as the app's is, reads them too.
        let installed = BoxHelperBundle.installed(in: box)
        try FileManager.default.createDirectory(at: installed.deletingLastPathComponent(), withIntermediateDirectories: true)
        #expect(try Self.ran("/usr/bin/ditto", [helperInApp.path, installed.path]).status == 0)
        #expect(try helper(["keys", "check"], bundle: installed).status == 0)
        // Asked again before its copies were taken away (a move that went back, its `uncopy` not
        // run): refused, never taken for the app's keys as they are now.
        #expect(throws: KeychainMove.Failure.self) { try move.copy(trusting: helperInApp) }
    }

    @Test func itemsAlreadyUnderTheHelpersNamesAreNeverTakenForCopies() throws {
        defer { cleanUp() }
        addOriginals()
        // Left by an earlier box (removed, or set aside), with an older value.
        #expect(keychain.add("\(Self.helperID).integrations", "KUVO_KEY_GITHUB_TOKEN", Data("ghp_old".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        #expect(throws: KeychainMove.Failure.leftovers("integrations/KUVO_KEY_GITHUB_TOKEN")) { try move.copy(trusting: helperInApp) }
        #expect(try move.journal() == nil, "nothing journaled, nothing made")
        #expect(keychain.items("\(Self.helperID).phone-link") == [])
    }

    @Test func aMoveThatWentBackTakesTheCopiesAwayAndLeavesTheOriginals() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        // The app can't take them away itself: only a program an item names may.
        #expect(keychain.delete("\(Self.helperID).phone-link", "key") != errSecSuccess)
        let uncopied = try helper(["keys", "uncopy"])
        #expect(uncopied.status == 0, "\(uncopied.errors)")
        for service in KeychainMove.services {
            #expect(keychain.items("\(Self.helperID).\(service)") == [], "no copy left in \(service)")
        }
        #expect(keychain.read("\(Self.app).phone-link", "key") == .found(Self.linkKey))
        #expect(keychain.items("\(Self.app).vault")?.count == 2)
        #expect(try move.journal() == nil)
    }

    @Test func aMoveStoppedPartWayTakesAwayWhatItMadeAndOnlyThat() throws {
        defer { cleanUp() }
        addOriginals()
        // As if it stopped after its journal and one copy: the journal lists every one it would make.
        try move.copy(trusting: helperInApp)
        var journal = try #require(try move.journal())
        journal.state = .copying
        try move.write(journal)
        #expect(throws: KeychainMove.Failure.self) { try move.deleteOriginals() }
        #expect(keychain.exists("\(Self.app).phone-link", "key") == true, "the originals stay while the copies may not all be there")
        // Never taken up again as it was (its copies may be older than the app's keys are now): its
        // copies taken away first, then copied afresh.
        #expect(throws: KeychainMove.Failure.self) { try move.copy(trusting: helperInApp) }
        #expect(try helper(["keys", "uncopy"]).status == 0)
        #expect(try move.copy(trusting: helperInApp) == 6)
        #expect(try helper(["keys", "uncopy"]).status == 0)
        #expect(keychain.items("\(Self.helperID).phone-link") == [])
        #expect(keychain.exists("\(Self.app).phone-link", "key") == true)
    }

    @Test func aCopyWhoseOriginalIsGoneIsNeverTakenAway() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        // The originals' deletion cut off after its first (the journal says so before it begins).
        var journal = try #require(try move.journal())
        journal.state = .settling
        try move.write(journal)
        #expect(keychain.delete("\(Self.app).phone-link", "key") == errSecSuccess)
        #expect(try helper(["keys", "uncopy"]).status != 0, "a move past the point of going back keeps its copies")
        #expect(keychain.exists("\(Self.helperID).phone-link", "key") == true, "the box's only link key")
        // The deletion finishes forward.
        journal.state = .settling
        try move.write(journal)
        try move.deleteOriginals()
        #expect(try move.journal()?.state == .settled)
        #expect(keychain.items("\(Self.app).integrations") == [])
    }

    @Test func aKeyTakenAwayAfterAMoveWentBackGoesFromTheCopiesToo() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        // The box ran in the app's folder again, and an integration's key was taken away there.
        #expect(keychain.delete("\(Self.app).integrations", "KUVO_KEY_GITHUB_TOKEN") == errSecSuccess)
        #expect(try helper(["keys", "uncopy"]).status == 0)
        #expect(keychain.items("\(Self.helperID).integrations") == [])
        #expect(try move.journal() == nil)
    }

    @Test func onceTheMoveIsDoneItsCopiesAreNeverTakenAway() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        // Done, the app's own not deleted yet (its keeper hasn't run since): the copies are the box's.
        try write(box.appending(path: "updates/rehome/state.json"), #"{"state":"done","way":"move"}"#)
        let refused = try helper(["keys", "uncopy"])
        #expect(refused.status != 0)
        #expect(refused.errors.contains("moved already"))
        #expect(keychain.items("\(Self.helperID).phone-link")?.count == 3)
    }

    @Test func leftoversFromAnEarlierBoxAreSetAsideWhereTheAppHasItsOwn() throws {
        defer { cleanUp() }
        addOriginals()
        #expect(keychain.add("\(Self.helperID).integrations", "KUVO_KEY_GITHUB_TOKEN", Data("ghp_old".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        #expect(keychain.add("\(Self.helperID).integrations", "KUVO_KEY_ONLY_THERE", Data("x".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        let cleared = try helper(["keys", "clear"])
        #expect(cleared.status == 0, "\(cleared.errors)")
        let answer = said(cleared)
        #expect(answer["setAside"] as? [String] == ["integrations/KUVO_KEY_GITHUB_TOKEN"])
        #expect(answer["kept"] as? [String] == ["integrations/KUVO_KEY_ONLY_THERE"])
        #expect(keychain.items("\(Self.helperID).integrations")?.map(\.account) == ["KUVO_KEY_ONLY_THERE"])
        // Set aside under a dated name, never deleted.
        let aside = try #require(answer["aside"] as? String)
        #expect(aside.hasPrefix("earlier-"))
        #expect(keychain.items("\(Self.helperID).\(aside).integrations")?.map(\.account) == ["KUVO_KEY_GITHUB_TOKEN"])
        // A box with keys of its own here keeps them all.
        try write(box.appending(path: "box/keychain.json"), #"{"has":["phone-link/key"]}"#)
        #expect(try helper(["keys", "clear"]).status != 0)
        #expect(keychain.items("\(Self.helperID).integrations")?.count == 1)
    }

    /// Work Queue #756: a move finished (the app's keys copied, its own gone), Kuvo was removed and
    /// its home set aside, then the earlier app's folder moved again. The helper's items are the
    /// only keys this Mac has: the move takes them as they are, and going back leaves them.
    @Test func aMoveAgainAfterAnEarlierOneFinishedTakesTheBoxsOwnKeys() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        try move.deleteOriginals()
        // The earlier box made one of its own since.
        #expect(keychain.add("\(Self.helperID).vault", "v_madelater", Data("{}".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        try FileManager.default.removeItem(at: move.journalFile)
        #expect(try move.copy(trusting: helperInApp) == 7)
        let journal = try #require(try move.journal())
        #expect(journal.state == .copied)
        #expect(kept().count == 7)
        #expect(try helper(["keys", "check"]).status == 0)
        // Gone back before it finished: the box's own stay.
        #expect(try helper(["keys", "uncopy"]).status == 0)
        #expect(keychain.items("\(Self.helperID).phone-link")?.count == 3)
        #expect(keychain.items("\(Self.helperID).vault")?.count == 3)
        // Tried again, and finished.
        #expect(try move.copy(trusting: helperInApp) == 7)
        try move.deleteOriginals()
        #expect(try move.journal()?.state == .settled)
        #expect(keychain.items("\(Self.helperID).phone-link")?.count == 3)
    }

    /// The same, before the earlier move took the app's own away: the move refuses, the helper sets
    /// the earlier box's aside where the app has its own (a link's keys go together), and the move
    /// goes on with the app's keys and the box's own vault key.
    @Test func aMoveAgainBeforeAnEarlierOneSettledCopiesTheAppsKeysAndSetsTheBoxsAside() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        try FileManager.default.removeItem(at: move.journalFile)
        #expect(keychain.add("\(Self.helperID).vault", "v_madelater", Data("{}".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        #expect(keychain.add("\(Self.helperID).phone-link", "rotated", Data("r".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        #expect(throws: KeychainMove.Failure.self) { try move.copy(trusting: helperInApp) }
        #expect(try move.journal() == nil)
        let cleared = try helper(["keys", "clear"])
        #expect(cleared.status == 0, "\(cleared.errors)")
        let answer = said(cleared)
        let aside = try #require(answer["aside"] as? String)
        #expect(answer["kept"] as? [String] == ["vault/v_madelater"])
        #expect(keychain.items("\(Self.helperID).\(aside).phone-link")?.count == 4)
        #expect(keychain.items("\(Self.helperID).\(aside).vault")?.count == 2)
        #expect(try move.copy(trusting: helperInApp) == 7)
        #expect(try helper(["keys", "check"]).status == 0)
        #expect(keychain.items("\(Self.helperID).phone-link")?.map(\.account).sorted() == ["key", "secret", "sign"])
        #expect(kept() == ["vault/v_madelater"])
    }

    /// The journal's items the move kept as the box's own (`kept`), by name.
    private func kept() -> [String] {
        guard let data = try? Data(contentsOf: move.journalFile),
              let items = (try? JSONSerialization.jsonObject(with: data) as? [String: Any])?["items"] as? [[String: Any]] else { return [] }
        return items.filter { $0["kept"] as? Bool == true }.compactMap { item in (item["service"] as? String).flatMap { service in (item["account"] as? String).map { "\(service)/\($0)" } } }
    }

    @Test func theOriginalsGoOnlyOnceTheMoveIsDoneAndTheirCopiesAreThere() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        // A copy that went missing (anything can take one it's trusted by away): the originals stay.
        #expect(try helper(["keys", "uncopy"]).status == 0)
        try move.copy(trusting: helperInApp)
        try move.deleteOriginals()
        for service in KeychainMove.services {
            #expect(keychain.items("\(Self.app).\(service)") == [], "no original left in \(service)")
        }
        #expect(try move.journal()?.state == .settled)
        #expect(try helper(["keys", "check"]).status == 0, "the helper's are the box's now")
        // Settled already: done.
        try move.deleteOriginals()
    }

    @Test func movingBackRemakesTheAppsItemsFromTheHelpersAndTakesItsOwnAway() throws {
        defer { cleanUp() }
        addOriginals()
        try move.copy(trusting: helperInApp)
        // Before the app's own are gone, it changes nothing.
        let early = try helper(["keys", "back", "--app", appBundle.path])
        #expect(early.status != 0)
        #expect(early.errors.contains("still in your Keychain"))
        #expect(keychain.items("\(Self.helperID).phone-link")?.count == 3)
        try move.deleteOriginals()
        // A key saved since the move, the helper's own now.
        #expect(keychain.add("\(Self.helperID).integrations", "KUVO_KEY_SLACK_TOKEN", Data("xoxb".utf8), label: "Kuvo Code integration key", trusting: [helperInApp]) == errSecSuccess)
        let back = try helper(["keys", "back", "--app", appBundle.path])
        #expect(back.status == 0, "\(back.errors)")
        for service in KeychainMove.services {
            #expect(keychain.items("\(Self.helperID).\(service)") == [], "no copy left in \(service)")
        }
        #expect(keychain.items("\(Self.app).integrations")?.map(\.account) == ["KUVO_KEY_GITHUB_TOKEN", "KUVO_KEY_SLACK_TOKEN"])
        #expect(keychain.items("\(Self.app).phone-link")?.count == 3)
        #expect(try move.journal() == nil)
        // Each made trusting the app, as the app reads them.
        let lists = try Self.ran("/usr/bin/security", ["dump-keychain", "-a", keychainFile.path]).output
        #expect(lists.contains(appBundle.path))
        // Only Kuvo itself is trusted with them.
        let refused = try helper(["keys", "back", "--app", helperInApp.path])
        #expect(refused.status != 0)
    }

    // MARK: Keeping a box

    /// The box's keeper and its `serve`, as stand-ins that note what they're given: the keeper its
    /// process and parent, then waits (TERM ends it); `serve` its first line on stdin, then waits for
    /// stdin to close. Each gives up by itself after two minutes.
    private func standIns() throws {
        try write(box.appending(path: "box/kind"), "mac\n")
        let script = """
        #!/bin/sh
        K="$HOME/\(BoxHelperBundle.homeFolder)"
        R="$K/run"
        case "$1" in
        keep)
          echo $$ >"$R/box.pid"
          printf '%s\n' "$HOME" >"$HOME/keep.home"
          echo "$PPID" >"$HOME/keep.parent"
          trap 'echo term >>"$HOME/keep.log"; exit 0' TERM
          i=0; while [ $i -lt 1200 ] && [ ! -f "$HOME/keep.end" ]; do /bin/sleep 0.1; i=$((i + 1)); done
          echo ended >>"$HOME/keep.log"
          ;;
        serve)
          echo $$ >"$HOME/serve.pid"
          trap 'echo signalled >>"$HOME/serve.log"; exit 1' TERM
          IFS= read -r line; printf '%s\\n' "$line" >"$HOME/serve.stdin"
          cat >"$HOME/serve.rest"
          echo closed >>"$HOME/serve.log"
          ;;
        esac
        """
        try write(box.appending(path: "bin/kuvo-start"), script, executable: true)
    }

    /// A process's end, for an async test (where `waitUntilExit` can wait for good): its status.
    final class Ended: @unchecked Sendable {
        private let lock = NSLock()
        private var status: Int32?
        func note(_ status: Int32) { lock.withLock { self.status = status } }
        var value: Int32? { lock.withLock { status } }
    }

    struct Kept {
        let process: Process
        let ended: Ended
        var isRunning: Bool { ended.value == nil }
    }

    private func keeping(_ more: [String] = [], mode: String? = "keep", environment: [String: String] = [:]) throws -> Kept {
        let process = Process()
        let ended = Ended()
        process.terminationHandler = { ended.note($0.terminationStatus) }
        process.executableURL = BoxHelperBundle.executable(of: helperInApp)
        process.arguments = [mode].compactMap { $0 } + own + more
        process.environment = ["HOME": home.path, "PATH": "/usr/bin:/bin"].merging(environment) { $1 }
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        return Kept(process: process, ended: ended)
    }

    private func json(_ file: URL) -> [String: Any] {
        (try? JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any]) ?? [:]
    }

    private func linkKeys(_ response: [String: Any]) -> [String: String] {
        response.compactMapValues { $0 as? String }
    }

    private func post(_ host: [String: Any], _ path: String, _ body: [String: Any], authorized: Bool = true, vault: String? = nil, at: String? = nil, format: String? = nil) async throws -> (status: Int, json: [String: Any]) {
        var request = URLRequest(url: try #require(URL(string: "\(host["url"] as? String ?? "")\(path)")))
        request.httpMethod = "POST"
        let data = try JSONSerialization.data(withJSONObject: body)
        request.httpBody = data
        request.setValue(format, forHTTPHeaderField: "x-kuvo-host-version")
        if authorized { request.setValue("Bearer \(host["password"] as? String ?? "")", forHTTPHeaderField: "authorization") }
        if let vault {
            let at = at ?? String(Int(Date().timeIntervalSince1970 * 1000))
            let hash = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
            let signed = Data("kuvo-host-vault-call\u{0}\(path.dropFirst())\u{0}\(hash)\u{0}\(at)".utf8)
            let auth = HMAC<SHA256>.authenticationCode(for: signed, using: SymmetricKey(data: Data(vault.utf8))).map { String(format: "%02x", $0) }.joined()
            request.setValue(auth, forHTTPHeaderField: "x-kuvo-vault-auth")
            request.setValue(at, forHTTPHeaderField: "x-kuvo-vault-at")
        }
        let (answer, response) = try await URLSession(configuration: .ephemeral).data(for: request)
        return ((response as? HTTPURLResponse)?.statusCode ?? 0, (try? JSONSerialization.jsonObject(with: answer) as? [String: Any]) ?? [:])
    }

    @Test func itRunsTheBoxsKeeperAndServerUnderItWithTheVaultsSecretsOnStdin() async throws {
        try standIns()
        let helper = try keeping()
        defer { cleanUp([helper]) }
        let hostFile = run.appending(path: "host.json"), stdin = home.appending(path: "serve.stdin")
        until { FileManager.default.fileExists(atPath: hostFile.path) && !text(stdin).isEmpty && !text(home.appending(path: "keep.parent")).isEmpty }
        // Its keeper, its own child, in a session of its own (as kuvo-start starts one).
        let keeper = try #require(Int32(text(run.appending(path: "box.pid")).trimmingCharacters(in: .whitespacesAndNewlines)))
        #expect(text(home.appending(path: "keep.parent")).trimmingCharacters(in: .whitespacesAndNewlines) == "\(helper.process.processIdentifier)")
        #expect(getsid(keeper) == keeper)
        // Given HOME as a shell writes it, no slash at its end: its engine runs as
        // ".../.kuvo-code/engine/...", the path an update run from Kuvo stops.
        #expect(text(home.appending(path: "keep.home")).trimmingCharacters(in: .newlines) == home.standardizedFileURL.path(percentEncoded: false).replacing(/\/$/, with: ""))
        // Its server, given its password and the vault's secrets on stdin (a box that never had a
        // vault key gets one made).
        let given = try #require(try JSONSerialization.jsonObject(with: Data(text(stdin).utf8)) as? [String: Any])
        #expect((given["password"] as? String)?.count == 64)
        let vaultSecret = try #require(given["hostVaultSecret"] as? String)
        #expect(vaultSecret.count == 64)
        #expect((given["vaultFileKey"] as? String)?.isEmpty == false)
        // And that it leaves by itself for a new build of it, so the box never hands it over.
        #expect(given["renews"] as? Bool == true)
        // Where its host interface answers, only for you to read.
        let host = json(hostFile)
        #expect((try FileManager.default.attributesOfItem(atPath: hostFile.path)[.posixPermissions] as? Int) == 0o600)
        let port = try #require(URL(string: host["url"] as? String ?? "")?.port)
        // It proves it's what wrote host.json, as the box asks first.
        let nonce = String(repeating: "n", count: 32)
        let hello = try await post(host, "/hello", ["nonce": nonce, "vault": true], authorized: false)
        #expect(hello.json["proof"] as? String == HostProof.proof(of: nonce, at: "127.0.0.1:\(port)", password: host["password"] as? String ?? ""))
        #expect(hello.json["vaultProof"] as? String == HostProof.proof(of: nonce, at: "127.0.0.1:\(port)", password: vaultSecret, tag: "kuvo-host-vault"))
        // Nothing without its password, and only Kuvo's own keys.
        #expect(try await post(host, "/keys/names", [:], authorized: false).status == 401)
        #expect(try await post(host, "/keys/get", ["name": "HOME"]).status == 400)
        // A key saved, read, listed and taken away, in its own items.
        let name = "KUVO_KEY_GITHUB_TOKEN__BOT_HOSTED"
        #expect(try await post(host, "/keys/set", ["name": name, "value": "ghp_helper"]).status == 200)
        #expect(keychain.items("\(Self.helperID).integrations")?.map(\.account) == [name])
        #expect(try await post(host, "/keys/get", ["name": name]).json["value"] as? String == "ghp_helper")
        #expect(try await post(host, "/keys/names", ["suffix": "__BOT_HOSTED"]).json["names"] as? [String] == [name])
        #expect(try await post(host, "/keys/delete", ["name": name]).status == 200)
        #expect(try await post(host, "/keys/get", ["name": name]).status == 404)
        // The vault's values, only with the box's proof, each proof once.
        let at = String(Int(Date().timeIntervalSince1970 * 1000))
        #expect(try await post(host, "/vault/set", ["id": "v_abcdefghij", "values": ["password": "hunter2"]]).status == 403)
        #expect(try await post(host, "/vault/set", ["id": "v_abcdefghij", "values": ["password": "hunter2"]], vault: vaultSecret, at: at).status == 200)
        #expect(try await post(host, "/vault/set", ["id": "v_abcdefghij", "values": ["password": "hunter2"]], vault: vaultSecret, at: at).status == 403, "a proof works once")
        #expect(try await post(host, "/vault/get", ["id": "v_abcdefghij"], vault: vaultSecret).json["values"] as? [String: String] == ["password": "hunter2"])
        // This Mac's link keys, made the first time, the same after.
        #expect(try await post(host, "/link/identity", [:], format: "90").status == 400)
        let identity = try await post(host, "/link/identity", [:], format: "1")
        #expect(identity.status == 200)
        #expect(Set(linkKeys(identity.json).keys) == ["key", "secret", "sign"])
        #expect(identity.json["rotation"] as? Bool == true)
        #expect(linkKeys(try await post(host, "/link/identity", [:]).json) == linkKeys(identity.json))
        // Noted as this box's, never to be made again.
        #expect(Set(json(box.appending(path: "box/keychain.json"))["has"] as? [String] ?? []) == ["phone-link/key", "phone-link/secret", "phone-link/sign", "vault/files"])
        // What only the open app answers.
        #expect(try await post(host, "/link/route", ["method": "GET", "path": "x"]).status == 503)

        // launchd stopping it: its server's stdin closed, its keeper told, its record gone, and it ends cleanly.
        kill(helper.process.processIdentifier, SIGTERM)
        until { !helper.isRunning }
        #expect(helper.ended.value == 0)
        until { text(home.appending(path: "serve.log")) == "closed\n" && text(home.appending(path: "keep.log")) == "term\n" }
        #expect(text(home.appending(path: "serve.log")) == "closed\n", "serve: \(text(home.appending(path: "serve.log"))) stdin: \(text(stdin))")
        #expect(text(home.appending(path: "keep.log")) == "term\n")
        #expect(!FileManager.default.fileExists(atPath: hostFile.path))
    }

    /// An update signed with another certificate: the items trust the Helper before it. Its trial asks
    /// (`keys readable`), and the box is told which item, what macOS said and that unlocking the Mac
    /// wouldn't help, with nothing made in the items' place.
    @Test func itemsAnotherHelperMadeAreRefusedByNameNeverAsLocked() async throws {
        try standIns()
        #expect(try helper(["keys", "readable"]).status == 0, "a new box has no items yet")
        for (account, value) in [("key", Self.linkKey), ("secret", Self.relaySecret), ("sign", Self.signingKey)] {
            #expect(keychain.add("\(Self.helperID).phone-link", account, value, label: nil, trusting: [URL(filePath: "/usr/bin/true")]) == errSecSuccess)
        }
        #expect(keychain.add("\(Self.helperID).integrations", "KUVO_KEY_GITHUB_TOKEN", Data("ghp_kept".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        #expect(keychain.add("\(Self.helperID).vault", "v_abcdefghij", Data(#"{"password":"hunter2"}"#.utf8), label: nil, trusting: [URL(filePath: "/usr/bin/true")]) == errSecSuccess)
        let asked = try helper(["keys", "readable"])
        #expect(asked.status == 1, "\(asked.output) \(asked.errors)")
        #expect(said(asked)["locked"] as? Bool == false)
        let refused = try #require(said(asked)["refused"] as? [String: Int])
        #expect(Set(refused.keys) == ["phone-link/key", "phone-link/secret", "phone-link/sign", "vault/v_abcdefghij"])
        #expect(Set(refused.values).isSubset(of: [Int(errSecAuthFailed), Int(errSecInteractionNotAllowed)]), "\(refused)")
        #expect(!(asked.output + asked.errors).contains("hunter2"))

        let helper = try keeping()
        defer { cleanUp([helper]) }
        let hostFile = run.appending(path: "host.json"), stdin = home.appending(path: "serve.stdin")
        until { FileManager.default.fileExists(atPath: hostFile.path) && !text(stdin).isEmpty }
        let identity = try await post(json(hostFile), "/link/identity", [:])
        #expect(identity.status == 503)
        #expect(identity.json["reason"] as? String == "refused")
        #expect(identity.json["item"] as? String == "phone-link/key")
        #expect(identity.json["status"] as? Int == refused["phone-link/key"])
        #expect(keychain.items("\(Self.helperID).phone-link")?.count == 3)
        // One it can't read isn't one that has no values.
        let given = try #require(try JSONSerialization.jsonObject(with: Data(text(stdin).utf8)) as? [String: Any])
        let vault = try #require(given["hostVaultSecret"] as? String)
        #expect(try await post(json(hostFile), "/vault/get", ["id": "v_abcdefghij"], vault: vault).status == 503)
        #expect(try await post(json(hostFile), "/vault/get", ["id": "v_bcdefghijk"], vault: vault).status == 404)
    }

    /// Started while the Keychain is locked (a Mac that signs in by itself): the keeper runs, and
    /// the server starts as soon as it's unlocked instead of ending and being tried later and later.
    @Test func theServerWaitsForALockedKeychainAndStartsOnceItsUnlocked() async throws {
        try standIns()
        for (account, value) in [("key", Self.linkKey), ("secret", Self.relaySecret), ("sign", Self.signingKey)] {
            #expect(keychain.add("\(Self.helperID).phone-link", account, value, label: nil, trusting: [helperInApp]) == errSecSuccess)
        }
        // (A test's Helper unlocks its keychain with the password it's given: here a wrong one.)
        try Self.ran("/usr/bin/security", ["lock-keychain", keychainFile.path])
        let wrong = ["--home", box.path, "--test-keychain", keychainFile.path, "--test-keychain-password", "not-its-password"]
        let program = BoxHelperBundle.executable(of: helperInApp).path
        let environment = ["HOME": home.path, "PATH": "/usr/bin:/bin"]
        #expect(try Self.ran(program, ["keys", "readable"] + wrong, environment: environment).status == 3)
        let process = Process(), ended = Ended()
        process.terminationHandler = { ended.note($0.terminationStatus) }
        process.executableURL = URL(filePath: program)
        process.arguments = ["keep"] + wrong + ["--test-look-every", "0.1"]
        process.environment = environment
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        let helper = Kept(process: process, ended: ended)
        defer { cleanUp([helper]) }
        let hostFile = run.appending(path: "host.json"), stdin = home.appending(path: "serve.stdin")
        until { FileManager.default.fileExists(atPath: hostFile.path) && !text(home.appending(path: "keep.parent")).isEmpty }
        let identity = try await post(json(hostFile), "/link/identity", [:])
        #expect(identity.status == 503)
        #expect(identity.json["reason"] as? String == "locked")
        #expect(!FileManager.default.fileExists(atPath: stdin.path), "no server without this Mac's keys")
        try Self.ran("/usr/bin/security", ["unlock-keychain", "-p", "trial4", keychainFile.path])
        until { !text(stdin).isEmpty }
        #expect(!text(stdin).isEmpty)
        let given = try #require(try JSONSerialization.jsonObject(with: Data(text(stdin).utf8)) as? [String: Any])
        #expect((given["vaultFileKey"] as? String)?.isEmpty == false)
        #expect(try await post(json(hostFile), "/link/identity", [:]).status == 200)
    }

    @Test func keysTheBoxHadAreNeverMadeAgain() async throws {
        try standIns()
        // This box had its link's keys and its vault's key; they're gone from the Keychain now.
        try write(box.appending(path: "box/keychain.json"), #"{"has":["phone-link/key","phone-link/secret","phone-link/sign","vault/files"]}"#)
        let helper = try keeping()
        defer { cleanUp([helper]) }
        let hostFile = run.appending(path: "host.json"), stdin = home.appending(path: "serve.stdin")
        until { FileManager.default.fileExists(atPath: hostFile.path) && !text(stdin).isEmpty }
        let given = try #require(try JSONSerialization.jsonObject(with: Data(text(stdin).utf8)) as? [String: Any])
        #expect(given["vaultFileKey"] == nil, "no new vault key: the box's files stay signed with the one it had")
        let identity = try await post(json(hostFile), "/link/identity", [:])
        #expect(identity.status == 503)
        #expect((identity.json["message"] as? String)?.contains("missing from your Keychain") == true)
        #expect(keychain.items("\(Self.helperID).phone-link") == [], "none made in their place")
        #expect(keychain.items("\(Self.helperID).vault") == [])
    }

    @Test @MainActor func stagedLinkUsesOnlyTheIdentityCommittedByTheBox() async throws {
        let helper = BoxHelperHost(home: box, keychain: keychain, prefix: Self.helperID, app: Self.app)
        defer { helper.stop(); cleanUp() }
        try await helper.start()
        let host = json(helper.file)
        let service = "\(Self.helperID).phone-link"
        #expect(try await post(host, "/link/inspect", [:], authorized: false).status == 401)
        #expect(try await post(host, "/link/inspect", [:]).status == 503)
        #expect(keychain.read(service, "key") == .missing)
        let first = try await post(host, "/link/identity", [:])
        #expect(linkKeys(try await post(host, "/link/inspect", [:]).json) == linkKeys(first.json))
        let firstKey = try #require(keychain.read(service, "key").data)
        let original = try #require(LinkIdentityRotation.publicKey(of: firstKey))
        let link = run.appending(path: "link.json")
        try write(link, #"{"formatVersion":1,"keyNow":"\#(original)","departedKey":"\#(original)"}"#)
        let stage = ["stage": Data(repeating: 13, count: 32).base64URLText, "previous": original]
        #expect(try await post(host, "/link/rotate", stage, authorized: false).status == 401)
        let candidate = try await post(host, "/link/rotate", stage)
        #expect(candidate.status == 200)
        #expect(linkKeys(first.json) != linkKeys(candidate.json))
        #expect(linkKeys(try await post(host, "/link/rotate", stage).json) == linkKeys(candidate.json))
        #expect(linkKeys(try await post(host, "/link/identity", [:]).json) == linkKeys(first.json))
        let bytes = try #require(keychain.read(service, "pending").data)
        let replacement = try #require(LinkIdentityRotation.read(bytes))
        let renewed = try #require(LinkIdentityRotation.publicKey(of: replacement.key))
        // The database committed, but the selection file still names the original.
        #expect(linkKeys(try await post(host, "/link/inspect", ["keyNow": renewed]).json) == linkKeys(candidate.json))
        #expect(keychain.read(service, "key").data == firstKey)
        #expect(keychain.read(service, "pending").data == bytes)
        #expect(linkKeys(try await post(host, "/link/inspect", [:]).json) == linkKeys(first.json))
        helper.stop()
        try write(link, #"{"formatVersion":1,"keyNow":"\#(renewed)","departedKey":"\#(original)"}"#)
        try await helper.start()
        let restarted = json(helper.file)
        #expect(linkKeys(try await post(restarted, "/link/inspect", [:]).json) == linkKeys(candidate.json))
        #expect(keychain.read(service, "key").data == firstKey)
        #expect(keychain.read(service, "pending").data == bytes)
        #expect(linkKeys(try await post(restarted, "/link/identity", [:]).json) == linkKeys(candidate.json))
        #expect(keychain.read(service, "pending") == .missing)
        #expect(try await post(restarted, "/link/rotate", stage).status == 409)
    }

    @Test @MainActor func linkRotationIsAtomicAndRetriesTheSameIdentity() async throws {
        let helper = BoxHelperHost(home: box, keychain: keychain, prefix: Self.helperID, app: Self.app)
        defer { helper.stop(); cleanUp() }
        try await helper.start()
        let host = json(helper.file)
        let service = "\(Self.helperID).phone-link"
        func publicKey() throws -> String {
            let bytes = try #require(keychain.read(service, "key").data)
            let key = LinkIdentityRotation.read(bytes)?.key ?? bytes
            return try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: key).publicKey.rawRepresentation.base64URLText
        }
        let first = try await post(host, "/link/identity", [:])
        #expect(first.status == 200)
        let firstKey = try publicKey()
        let attempt = Data(repeating: 10, count: 32).base64URLText
        let nextAttempt = Data(repeating: 11, count: 32).base64URLText
        let rotate = ["attempt": attempt, "previous": firstKey]
        #expect(try await post(host, "/link/rotate", rotate, authorized: false).status == 401)
        #expect(try await post(host, "/link/rotate", ["attempt": "invalid", "previous": firstKey]).status == 400)
        let known = try Data(contentsOf: helper.record)
        try FileManager.default.removeItem(at: helper.record)
        try FileManager.default.createDirectory(at: helper.record, withIntermediateDirectories: false)
        // Without a durable record of the existing identity, its replacement cannot go ahead.
        #expect(try await post(host, "/link/rotate", rotate).status == 503)
        #expect(linkKeys(try await post(host, "/link/identity", [:]).json) == linkKeys(first.json))
        try FileManager.default.removeItem(at: helper.record)
        try known.write(to: helper.record)

        let rotated = try await post(host, "/link/rotate", rotate)
        #expect(rotated.status == 200)
        #expect(Set(linkKeys(rotated.json).keys) == ["key", "secret", "sign"])
        #expect(rotated.json["rotation"] as? Bool == true)
        for part in ["key", "secret", "sign"] {
            #expect(first.json[part] as? String != rotated.json[part] as? String)
        }
        let savedBytes = try #require(keychain.read(service, "key").data)
        let saved = try #require(LinkIdentityRotation.read(savedBytes))
        #expect(saved.attempt == attempt)
        #expect(saved.previous == firstKey)
        #expect(linkKeys(try await post(host, "/link/identity", [:]).json) == linkKeys(rotated.json))
        #expect(linkKeys(try await post(host, "/link/rotate", rotate).json) == linkKeys(rotated.json))
        #expect(try await post(host, "/link/rotate", ["attempt": attempt, "previous": publicKey()]).status == 409)
        #expect(try await post(host, "/link/rotate", ["attempt": nextAttempt, "previous": firstKey]).status == 409)

        helper.stop()
        try await helper.start()
        let restarted = json(helper.file)
        #expect(linkKeys(try await post(restarted, "/link/rotate", rotate).json) == linkKeys(rotated.json))
        let second = try await post(restarted, "/link/rotate", ["attempt": nextAttempt, "previous": publicKey()])
        #expect(second.status == 200)
        #expect(try await post(restarted, "/link/rotate", rotate).status == 409)
        #expect(linkKeys(try await post(restarted, "/link/identity", [:]).json) == linkKeys(second.json))

        #expect(keychain.set(service, "key", Data(repeating: 7, count: 32), label: nil) == errSecSuccess)
        #expect(try await post(restarted, "/link/identity", [:]).status == 503)
        #expect(try await post(restarted, "/link/rotate", rotate).status == 503)
        #expect(keychain.delete(service, "key") == errSecSuccess)
        #expect(try await post(restarted, "/link/identity", [:]).status == 503, "a lost identity is never recreated")
        #expect(try await post(restarted, "/link/rotate", rotate).status == 503)
        #expect(keychain.read(service, "key") == .missing)
        #expect(keychain.add(service, "key", try JSONEncoder().encode(saved), label: LinkIdentityRotation.label,
                             trusting: [URL(filePath: "/usr/bin/true")]) == errSecSuccess)
        #expect(isRefused(keychain.read(service, "key")))
        #expect(try await post(restarted, "/link/identity", [:]).status == 503)
        #expect(try await post(restarted, "/link/rotate", rotate).status == 503)
    }

    @Test func movingBackPreservesAllThreeRotatedLinkKeys() throws {
        defer { cleanUp() }
        let service = "\(Self.helperID).phone-link"
        let previous = Curve25519.KeyAgreement.PrivateKey().publicKey.rawRepresentation.base64URLText
        let rotation = LinkIdentityRotation.make(attempt: Data(repeating: 12, count: 32).base64URLText, previous: previous)
        #expect(keychain.add(service, "key", try JSONEncoder().encode(rotation), label: nil) == errSecSuccess)
        // Only the rotation record is authoritative, even if the inactive legacy accounts went away.
        let security = URL(filePath: "/usr/bin/security")
        try move.back(trusting: security)
        #expect(keychain.items(service) == [])
        for (account, bytes) in rotation.parts {
            let shown = try Self.ran(security.path, ["find-generic-password", "-g", "-s", "\(Self.app).phone-link", "-a", account, keychainFile.path])
            #expect(shown.status == 0)
            #expect(shown.errors.lowercased().contains(bytes.map { String(format: "%02x", $0) }.joined()))
        }
    }

    @Test func afterTheMoveTheHelperReadsAndChangesTheKeysTheAppHad() async throws {
        try standIns()
        addOriginals()
        try move.copy(trusting: helperInApp)
        try move.deleteOriginals()
        let helper = try keeping()
        defer { cleanUp([helper]) }
        let hostFile = run.appending(path: "host.json"), stdin = home.appending(path: "serve.stdin")
        until { FileManager.default.fileExists(atPath: hostFile.path) && !text(stdin).isEmpty }
        let host = json(hostFile)
        let vaultSecret = try #require((try JSONSerialization.jsonObject(with: Data(text(stdin).utf8)) as? [String: Any])?["hostVaultSecret"] as? String)
        // The vault's file key the app kept, given to the box as it was.
        #expect(text(stdin).contains(#""vaultFileKey":"filekey""#))
        // Its copies, read and changed through the helper (their list names it alone).
        #expect(try await post(host, "/keys/get", ["name": "KUVO_KEY_GITHUB_TOKEN"]).json["value"] as? String == "ghp_trial4")
        #expect(try await post(host, "/keys/set", ["name": "KUVO_KEY_GITHUB_TOKEN", "value": "ghp_rotated"]).status == 200)
        #expect(try await post(host, "/keys/get", ["name": "KUVO_KEY_GITHUB_TOKEN"]).json["value"] as? String == "ghp_rotated")
        #expect(try await post(host, "/vault/get", ["id": "v_abcdefghij"], vault: vaultSecret).json["values"] as? [String: String] == ["password": "hunter2"])
        #expect(try await post(host, "/vault/ids", [:]).status == 403)
        #expect(try await post(host, "/vault/ids", [:], vault: vaultSecret).json["ids"] as? [String] == ["v_abcdefghij"])
        #expect(try await post(host, "/vault/set", ["id": "v_abcdefghij", "values": ["password": "rotated"]], vault: vaultSecret).status == 200)
        #expect(try await post(host, "/vault/get", ["id": "v_abcdefghij"], vault: vaultSecret).json["values"] as? [String: String] == ["password": "rotated"])
        #expect(try await post(host, "/vault/generations", ["file": "items", "generation": 3], vault: vaultSecret).json["generations"] as? [String: Int] == ["items": 3])
        // Its link keys, as the app had them: the same box to every phone and computer.
        #expect(linkKeys(try await post(host, "/link/identity", [:]).json) == [
            "key": Self.linkKey.base64URLText, "secret": Self.relaySecret.base64URLText, "sign": Self.signingKey.base64URLText,
        ])
        // What the box let go of, from its trash only, to the Finder's Trash (a test's own folder
        // elsewhere stays where it is).
        let outside = folder.appending(path: "outside")
        try write(outside.appending(path: "x"), "x")
        #expect(try await post(host, "/trash", ["path": outside.path]).status == 200)
        #expect(FileManager.default.fileExists(atPath: outside.path))
    }

    @Test func machineModeKeepsOnlyTheKeeperAndLeavesMachineCredentialsInPlace() throws {
        try standIns()
        try write(box.appending(path: "box/kind"), "machine\n")
        let key = box.appending(path: "box/keys/KUVO_KEY_GITHUB_TOKEN")
        try write(key, "machine-key")
        let helper = try keeping(["--test-permissions", "full-disk-access"], mode: "keep-machine")
        defer { cleanUp([helper]) }
        until { !text(home.appending(path: "keep.parent")).isEmpty }
        #expect(text(home.appending(path: "keep.parent")).trimmingCharacters(in: .whitespacesAndNewlines) == String(helper.process.processIdentifier))
        #expect(text(box.appending(path: "box/kind")) == "machine\n")
        #expect(text(key) == "machine-key")
        #expect(!FileManager.default.fileExists(atPath: run.appending(path: "host.json").path))
        #expect(!FileManager.default.fileExists(atPath: home.appending(path: "serve.stdin").path))
        let facts = run.appending(path: "permissions.json")
        until { json(facts)["fullDiskAccess"] as? Bool == true }
        #expect(json(facts)["fullDiskAccess"] as? Bool == true)
    }

    @Test func machinePermissionWatcherReportsFilesWithoutStartingAWorker() throws {
        try standIns()
        try write(box.appending(path: "box/kind"), "machine\n")
        let helper = try keeping(["--test-permissions", "full-disk-access"], mode: "watch-machine")
        defer { cleanUp([helper]) }
        let facts = run.appending(path: "permissions.json")
        until { json(facts)["fullDiskAccess"] as? Bool == true }
        #expect(json(facts)["pid"] as? Int == Int(helper.process.processIdentifier))
        #expect(json(facts)["fullDiskAccess"] as? Bool == true)
        #expect(text(home.appending(path: "keep.parent")).isEmpty)
        #expect(!FileManager.default.fileExists(atPath: run.appending(path: "host.json").path))
    }

    @Test func itStartsNoBoxWhileAMoveIsUnfinished() throws {
        try standIns()
        defer { cleanUp() }
        // The move's journal, part way.
        try write(box.appending(path: "updates/rehome/journal.json"), #"{"v":1,"step":"clone"}"#)
        #expect(try helper(["keep"]).status == 0)
        #expect(text(run.appending(path: "helper-trouble")).contains("is moving"))
        #expect(!FileManager.default.fileExists(atPath: run.appending(path: "box.pid").path))
        // Done, but its keys copied for a move that went back (the old box may run with them).
        try write(box.appending(path: "updates/rehome/journal.json"), #"{"v":1,"step":"done"}"#)
        addOriginals()
        try move.copy(trusting: helperInApp)
        #expect(try helper(["keep"]).status == 0)
        #expect(text(run.appending(path: "helper-trouble")).contains("hasn’t finished moving them"))
        #expect(!FileManager.default.fileExists(atPath: home.appending(path: "serve.stdin").path))
    }

    @Test func itsOwnBuildRunsOnlyYourBoxFromItsPlaceInIt() throws {
        defer { cleanUp() }
        let account = folder.appending(path: "account")
        let real = account.appending(path: ".kuvo-code")
        let installed = BoxHelperBundle.installed(in: real)
        try FileManager.default.createDirectory(at: installed, withIntermediateDirectories: true)
        try write(real.appending(path: "bin/kuvo-start"), "#!/bin/sh\n", executable: true)
        func box(_ given: String?, bundle: URL, keeping: Bool = true) -> Result<URL, BoxHelper.Refused> {
            BoxHelper.box(given: given, bundle: bundle, accountHome: account, pinned: true, keeping: keeping)
        }
        #expect(try box(nil, bundle: installed).get() == real)
        #expect(try box(real.path, bundle: installed).get() == real)
        // A folder of anyone's making, or a copy of the helper anywhere else: nothing.
        let elsewhere = folder.appending(path: "x")
        try FileManager.default.createDirectory(at: elsewhere.appending(path: "bin"), withIntermediateDirectories: true)
        #expect(throws: BoxHelper.Refused.self) { try box(elsewhere.path, bundle: installed).get() }
        #expect(throws: BoxHelper.Refused.self) { try box(nil, bundle: helperInApp).get() }
        #expect(throws: BoxHelper.Refused.self) { try box(nil, bundle: BoxHelperBundle.installed(in: elsewhere)).get() }
        // The keys' short runs from the app's copy, for your box alone.
        #expect(try box(nil, bundle: helperInApp, keeping: false).get() == real)
        #expect(throws: BoxHelper.Refused.self) { try box(elsewhere.path, bundle: helperInApp, keeping: false).get() }
        // A box others could change, or its keeper: not run.
        try FileManager.default.setAttributes([.posixPermissions: 0o777], ofItemAtPath: real.appending(path: "bin/kuvo-start").path)
        #expect(throws: BoxHelper.Refused.self) { try box(nil, bundle: installed).get() }
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: real.appending(path: "bin/kuvo-start").path)
        #expect(try box(nil, bundle: installed).get() == real)
        try FileManager.default.setAttributes([.posixPermissions: 0o777], ofItemAtPath: real.appending(path: "bin").path)
        #expect(throws: BoxHelper.Refused.self) { try box(nil, bundle: installed).get() }
    }

    @Test func itsKeysAreNeverChangedBesideTheHelperKeepingTheBox() async throws {
        try standIns()
        addOriginals()
        try move.copy(trusting: helperInApp)
        let helper = try keeping()
        defer { cleanUp([helper]) }
        until { FileManager.default.fileExists(atPath: run.appending(path: "host.json").path) || !helper.isRunning }
        // (A move that didn't finish: it starts nothing, and lets go of its lock.)
        until { !helper.isRunning }
        try write(box.appending(path: "updates/rehome/state.json"), #"{"state":"done","way":"move"}"#)
        let again = try keeping()
        defer { cleanUp([again]) }
        until { FileManager.default.fileExists(atPath: run.appending(path: "host.json").path) }
        let refused = try self.helper(["keys", "uncopy"])
        #expect(refused.status != 0)
        #expect(refused.errors.contains("is running this box"))
        #expect(keychain.items("\(Self.helperID).phone-link")?.count == 3)
    }

    @Test func itStartsNoKeeperThatNamesAnotherBox() throws {
        try standIns()
        defer { cleanUp() }
        let script = text(box.appending(path: "bin/kuvo-start")).replacingOccurrences(of: "K=\"$HOME/\(BoxHelperBundle.homeFolder)\"", with: "K=\"$HOME/.kuvo-code-elsewhere\"")
        try write(box.appending(path: "bin/kuvo-start"), script, executable: true)
        #expect(try helper(["keep"]).status == 0)
        #expect(text(run.appending(path: "helper-trouble")).contains("isn’t its own"))
        #expect(!FileManager.default.fileExists(atPath: run.appending(path: "box.pid").path))
    }

    @Test func aBoxTurnedOffTakesItsHelperWithIt() throws {
        try standIns()
        let helper = try keeping()
        defer { cleanUp([helper]) }
        until { !text(home.appending(path: "serve.stdin")).isEmpty && !text(run.appending(path: "box.pid")).isEmpty }
        // `kuvo-start off`: marked off, then its keeper ended.
        try write(run.appending(path: "off"), "")
        try write(home.appending(path: "keep.end"), "")
        until { !helper.isRunning }
        #expect(helper.ended.value == 0)
        #expect(text(home.appending(path: "serve.log")) == "closed\n")
        #expect(text(home.appending(path: "keep.log")) == "ended\n", "started once, never again")
    }

    /// Stop Kuvo on this Mac (`kuvo-start pause`): marked, then its keeper ended. The helper goes
    /// cleanly (launchd doesn't start it again), its server with it; the next helper to start (at
    /// login, or as the app opens) runs the box again, the mark from before it notwithstanding.
    @Test func kuvoStoppedUntilItNextStartsTakesItsHelperWithItAndTheNextStartRunsItAgain() throws {
        try standIns()
        let helper = try keeping()
        defer { cleanUp([helper]) }
        until { !text(home.appending(path: "serve.stdin")).isEmpty && !text(run.appending(path: "box.pid")).isEmpty }
        try write(run.appending(path: "paused"), "")
        try write(home.appending(path: "keep.end"), "")
        until { !helper.isRunning }
        #expect(helper.ended.value == 0)
        #expect(text(home.appending(path: "serve.log")) == "closed\n")
        #expect(text(home.appending(path: "keep.log")) == "ended\n", "started once, never again")
        // The next start: the mark is older than it, so it keeps the box again.
        try FileManager.default.setAttributes([.modificationDate: Date().addingTimeInterval(-60)], ofItemAtPath: run.appending(path: "paused").path)
        try FileManager.default.removeItem(at: home.appending(path: "keep.end"))
        try FileManager.default.removeItem(at: home.appending(path: "serve.stdin"))
        try FileManager.default.removeItem(at: run.appending(path: "box.pid"))
        let next = try keeping()
        defer { cleanUp([next]) }
        until { !text(home.appending(path: "serve.stdin")).isEmpty && !text(run.appending(path: "box.pid")).isEmpty }
        #expect(next.isRunning)
        #expect(!text(run.appending(path: "box.pid")).isEmpty, "its keeper runs again")
    }

    /// An update puts a new build of the helper in its place (the bundle swapped whole): it goes,
    /// stopping what it started as any exit does, and with the status its launch agent has launchd
    /// start it again for (any but a clean exit, which is for Stop Kuvo and the box turned off,
    /// above, alone): so it never stays gone after an update.
    @Test func aNewBuildPutInItsPlaceHasItGoForLaunchdToStartTheNewOne() throws {
        try standIns()
        let helper = try keeping(["--test-look-every", "0.2"])
        defer { cleanUp([helper]) }
        until { !text(home.appending(path: "serve.stdin")).isEmpty && !text(run.appending(path: "box.pid")).isEmpty }
        // The new build beside it, then renamed into its place, as an update swaps a bundle.
        let fresh = URL(filePath: helperInApp.path + ".new")
        try FileManager.default.copyItem(at: helperInApp, to: fresh)
        let plist = fresh.appending(path: "Contents/Info.plist")
        try write(plist, text(plist) + "\n")
        #expect(rename(helperInApp.path, helperInApp.path + ".old") == 0)
        #expect(rename(fresh.path, helperInApp.path) == 0)
        until { !helper.isRunning }
        #expect(helper.ended.value == BoxHelper.renewed)
        #expect(BoxHelper.renewed != 0, "launchd starts it again")
        #expect(text(home.appending(path: "serve.log")) == "closed\n")
        #expect(text(home.appending(path: "keep.log")).contains("term"))
    }

    /// As its own build runs (AppKit's run loop, for its menu bar item): SIGTERM still stops what it
    /// started before it goes, never an exit that leaves the box running.
    @Test func underAppKitsRunLoopItStillStopsWhatItStartedAsItGoes() throws {
        try standIns()
        let helper = try keeping(["--test-app-loop"])
        defer { cleanUp([helper]) }
        until { !text(home.appending(path: "serve.stdin")).isEmpty && !text(run.appending(path: "box.pid")).isEmpty }
        // (As launchd does: to the helper alone, not its group, which `serve` is in.)
        kill(helper.process.processIdentifier, SIGTERM)
        until { !helper.isRunning }
        #expect(helper.ended.value == 0)
        #expect(text(home.appending(path: "serve.log")) == "closed\n")
        #expect(text(home.appending(path: "keep.log")).contains("term"))
    }

    /// System Settings' Quit & Reopen: the box hears that it comes back before its server's stdin closes,
    /// and it exits so that launchd starts it again. Any other quit says nothing, and ends for good.
    @Test(arguments: [true, false]) @MainActor func quitToBeOpenedAgainItTellsTheBoxSoAndHasLaunchdStartIt(_ returns: Bool) throws {
        try standIns()
        let helper = try keeping(["--test-app-loop"] + (returns ? ["--test-quit-returns"] : []))
        defer { cleanUp([helper]) }
        until { !text(home.appending(path: "serve.stdin")).isEmpty && !text(run.appending(path: "box.pid")).isEmpty }
        kill(helper.process.processIdentifier, SIGTERM)
        until { !helper.isRunning }
        #expect(helper.ended.value == (returns ? BoxHelper.renewed : 0))
        #expect(text(home.appending(path: "serve.rest")) == (returns ? "{\"returns\":true}\n" : ""))
        #expect(text(home.appending(path: "serve.log")) == "closed\n")
        // Only System Settings' own quit is one: never yours, nor logging out.
        #expect(HelperApp.isSystemSettings("com.apple.systempreferences") && !HelperApp.isSystemSettings("com.apple.ActivityMonitor") && !HelperApp.isSystemSettings(nil))
        #expect(!HelperApp.returns(after: nil))
    }

    @Test func aSecondHelperForTheSameBoxGoesAtOnce() throws {
        try standIns()
        let first = try keeping()
        defer { cleanUp([first]) }
        until { FileManager.default.fileExists(atPath: run.appending(path: "host.json").path) }
        let second = try helper(["keep"])
        #expect(second.status == 0)
        #expect(first.isRunning)
    }

    @Test func aHelperChangedSinceItWasSignedStartsNothing() throws {
        defer { cleanUp() }
        try standIns()
        try write(helperInApp.appending(path: "Contents/Resources/extra"), "changed")
        let ran = try helper(["keep"])
        #expect(ran.status == 0, "cleanly, so launchd doesn't start it again and again")
        #expect(text(run.appending(path: "helper-trouble")).contains("has changed since installation"))
        #expect(!FileManager.default.fileExists(atPath: run.appending(path: "box.pid").path))
        #expect(!FileManager.default.fileExists(atPath: home.appending(path: "serve.stdin").path))
        #expect(!FileManager.default.fileExists(atPath: run.appending(path: "host.json").path))
    }

    // MARK: What macOS allows it

    @Test func itNotesWhatMacOSAllowsItForTheBoxAndTakesTheNoteAwayAsItGoes() throws {
        try standIns()
        let facts = run.appending(path: "permissions.json")
        let helper = try keeping(["--test-permissions", "screen-recording"])
        defer { cleanUp([helper]) }
        until { FileManager.default.fileExists(atPath: facts.path) }
        let noted = json(facts)
        #expect(noted["v"] as? Int == 1)
        #expect(noted["pid"] as? Int == Int(helper.process.processIdentifier), "whose word it is: the box tells one left by a helper that's gone")
        // And when that process started, to the second: its number alone could be another's later.
        let began = try #require(noted["started"] as? Int)
        #expect(abs(Double(began) - Date().timeIntervalSince1970) < 120, "\(began)")
        let etime = try Self.ran("/bin/ps", ["-o", "etime=", "-p", "\(helper.process.processIdentifier)"]).output.trimmingCharacters(in: .whitespaces).split(separator: ":").compactMap { Double($0.trimmingCharacters(in: .whitespacesAndNewlines)) }
        #expect(etime.count == 2 && abs(Date().timeIntervalSince1970 - (etime[0] * 60 + etime[1]) - Double(began)) <= 3, "as `ps` says of it, which is how the box checks: \(etime)")
        #expect(noted["screenRecording"] as? Bool == true)
        #expect(noted["accessibility"] as? Bool == false)
        #expect((try FileManager.default.attributesOfItem(atPath: facts.path)[.posixPermissions] as? Int) == 0o600)
        // Taken away by something else while it runs: noted again as it next looks.
        try FileManager.default.removeItem(at: facts)
        until { FileManager.default.fileExists(atPath: facts.path) }
        #expect(json(facts)["screenRecording"] as? Bool == true)
        // Stopped: nothing left saying what a helper that isn't running is allowed.
        kill(helper.process.processIdentifier, SIGTERM)
        until { !helper.isRunning }
        #expect(!FileManager.default.fileExists(atPath: facts.path))
    }

    @Test func aPermissionSwitchedOnWhileItRunsIsSeenAsTheBoxAsksWithoutStartingItAgain() async throws {
        // macOS answers Screen Recording once for each process, so it asks in a process of its own
        // each time (`permissions`, read here from the test's file, as macOS would say it then).
        try standIns()
        let facts = run.appending(path: "permissions.json"), said = folder.appending(path: "allowed")
        try write(said, "")
        let helper = try keeping(["--test-permissions-file", said.path])
        defer { cleanUp([helper]) }
        until { FileManager.default.fileExists(atPath: facts.path) && FileManager.default.fileExists(atPath: run.appending(path: "host.json").path) }
        #expect(json(facts)["screenRecording"] as? Bool == false)
        // Switched on in System Settings: the box, asked by a client, asks the helper, which notes
        // it before it answers.
        try write(said, "screen-recording,full-disk-access")
        let asked = try await post(json(run.appending(path: "host.json")), "/permissions", [:])
        #expect(asked.status == 200)
        #expect(json(facts)["fullDiskAccess"] as? Bool == true)
        #expect(json(facts)["screenRecording"] as? Bool == true)
        #expect(json(facts)["accessibility"] as? Bool == false)
        #expect(json(facts)["pid"] as? Int == Int(helper.process.processIdentifier), "still the helper's own word, which the box checks")
        #expect(helper.isRunning, "never started again for it")
        // A subprocess that failed to answer clears its last successful grant.
        try FileManager.default.removeItem(at: said)
        #expect(try await post(json(run.appending(path: "host.json")), "/permissions", [:]).status == 200)
        #expect(json(facts)["fullDiskAccess"] as? Bool == nil)
        #expect(json(facts)["observedAt"] as? Int != nil)
        // Switched off again: said as it's next asked.
        try write(said, "")
        #expect(try await post(json(run.appending(path: "host.json")), "/permissions", [:]).status == 200)
        #expect(json(facts)["screenRecording"] as? Bool == false)
        // Only for the box: nothing without its password.
        #expect(try await post(json(run.appending(path: "host.json")), "/permissions", [:], authorized: false).status == 401)
    }

    @Test func theBoxHasItAskMacOSForOnePermission() async throws {
        try standIns()
        let asked = folder.appending(path: "asked"), host = run.appending(path: "host.json")
        let helper = try keeping(["--test-asks-file", asked.path])
        defer { cleanUp([helper]) }
        until { FileManager.default.fileExists(atPath: host.path) }
        // Nothing is asked by itself: only for a button someone pressed.
        #expect(!FileManager.default.fileExists(atPath: asked.path))
        for permission in ["accessibility", "screenRecording", "fullDiskAccess"] {
            #expect(try await post(json(host), "/permissions/ask", ["permission": permission]).status == 200)
        }
        #expect(text(asked) == "accessibility\nscreenRecording\nfullDiskAccess\n")
        #expect(try await post(json(host), "/permissions/ask", ["permission": "camera"]).status == 400)
        #expect(try await post(json(host), "/permissions/ask", ["permission": "accessibility"], authorized: false).status == 401)
        #expect(text(asked).split(separator: "\n").count == 3)
    }

    /// launchd and `open` as this test has them: `launchctl print` says each of `running` in turn (the
    /// job's process, or none), the last from then on, and `kickstart` answers `status`. What was
    /// asked of either is in `called`, a line each, but for `print`.
    private func standInLaunchd(running: [Int32?], kickstart status: Int32) throws -> (tools: URL, called: URL) {
        let tools = home.appending(path: "tools"), called = tools.appending(path: "called")
        try? FileManager.default.removeItem(at: tools)
        try write(tools.appending(path: "running"), running.map { $0.map { "\tpid = \($0)\n" } ?? "\tstate = not running\n" }.joined())
        try write(tools.appending(path: "launchctl"), """
        #!/bin/sh
        cd '\(tools.path)' || exit 1
        if [ "$1" = print ]; then
            head -n 1 running
            [ "$(wc -l < running)" -le 1 ] || { tail -n +2 running > next; mv next running; }
            exit 0
        fi
        echo "launchctl $@" >> called
        exit \(status)
        """, executable: true)
        try write(tools.appending(path: "open"), "#!/bin/sh\necho \"open $@\" >> '\(called.path)'\n", executable: true)
        return (tools, called)
    }

    private var kickstart: String { "launchctl kickstart gui/\(getuid())/run.kuvo.code.machine\n" }

    @Test func openedOutsideItsLaunchJobItHandsOverToItAndKeepsTheBoxWhereLaunchdWont() throws {
        // As System Settings' Quit & Reopen opens it: with nothing said, and not by launchd.
        try standIns()
        func opened(running: [Int32?] = [nil], launchd status: Int32) throws -> (Kept, URL) {
            let (tools, called) = try standInLaunchd(running: running, kickstart: status)
            return (try keeping(mode: nil, environment: ["KUVO_TEST_UNINSTALL_TOOLS": tools.path]), called)
        }
        // (The one before still going, too: launchd starts nothing beside it.)
        for running in [[nil], [71, 71, nil]] as [[Int32?]] {
            let (first, called) = try opened(running: running, launchd: 0)
            until { !first.isRunning }
            #expect(first.process.terminationStatus == 0)
            #expect(text(called) == kickstart)
            #expect(text(home.appending(path: "keep.parent")).isEmpty, "it started nothing of its own")
        }
        // Its job off in Login Items, or not there: the box still runs.
        let (second, _) = try opened(launchd: 113)
        defer { cleanUp([second]) }
        until { !text(home.appending(path: "keep.parent")).isEmpty }
        #expect(second.isRunning)
    }

    // MARK: The copy in Kuvo.app

    /// Each way it can be opened, by what it's started with: whatever it is, launchd runs the box's own
    /// Helper, and this one ends, having made nothing and started nothing of a box.
    @Test(arguments: [
        ("a double click", []), ("a double click, on an older macOS", ["-psn_0_123456"]),
        ("Quit & Reopen", ["-ApplePersistenceIgnoreState", "NO"]), ("windows opened again at login", ["-NSQuitAlwaysKeepsWindows", "1"]),
        ("open by its ID", ["--args"]), ("a keeper's own words", ["keep"]), ("a machine keeper's words", ["keep-machine"]),
        ("a watcher's words", ["watch-machine"]), ("the Keychain's words", ["keys", "clear"]),
    ] as [(String, [String])])
    func theCopyInTheAppNeverRunsABoxNorStays(_ way: String, _ words: [String]) throws {
        defer { cleanUp() }
        try standIns()
        let (tools, called) = try standInLaunchd(running: [nil], kickstart: 0)
        let before = try FileManager.default.subpathsOfDirectory(atPath: box.path).sorted()
        let began = Date()
        let ran = try Self.ran(BoxHelperBundle.executable(of: HelperInApp.place(in: appBundle)).path, words + (words.first?.hasPrefix("k") == true ? own : []),
                               environment: ["HOME": home.path, "PATH": "/usr/bin:/bin", "KUVO_TEST_UNINSTALL_TOOLS": tools.path])
        #expect(ran.status == 0, "\(way)")
        #expect(Date().timeIntervalSince(began) < 5, "\(way): it stayed")
        #expect(text(called) == kickstart, "\(way)")
        #expect(text(home.appending(path: "keep.parent")).isEmpty && text(home.appending(path: "serve.pid")).isEmpty, "\(way): it kept a box")
        #expect(try FileManager.default.subpathsOfDirectory(atPath: box.path).sorted() == before, "\(way): it wrote in the box")
    }

    @Test func theCopyInTheAppWaitsForAHelperOnItsWayOutAndLeavesOneThatRuns() throws {
        defer { cleanUp() }
        let copy = BoxHelperBundle.executable(of: HelperInApp.place(in: appBundle)).path
        func opened(running: [Int32?], kickstart status: Int32) throws -> String {
            let (tools, called) = try standInLaunchd(running: running, kickstart: status)
            #expect(try Self.ran(copy, [], environment: ["HOME": home.path, "KUVO_TEST_UNINSTALL_TOOLS": tools.path]).status == 0)
            return text(called)
        }
        #expect(try opened(running: [71, 71, 71, nil], kickstart: 0) == kickstart)
        #expect(try opened(running: [71], kickstart: 0) == "", "one that runs is left alone")
        // Off in Login Items: your own Helper is opened instead, by its place, never by its ID.
        #expect(try opened(running: [nil], kickstart: 113) == kickstart, "nothing to open")
        let installed = BoxHelperBundle.installed(in: box)
        try FileManager.default.createDirectory(at: installed, withIntermediateDirectories: true)
        #expect(try opened(running: [nil], kickstart: 113) == kickstart + "open -n -g \(installed.path)\n")
    }

    @Test func theCopyInTheAppIsKuvoHelperToMacOSAndAboveEveryVersionOfIt() throws {
        defer { cleanUp() }
        let copy = HelperInApp.place(in: appBundle)
        func info(_ bundle: URL) throws -> [String: Any] {
            try #require(try PropertyListSerialization.propertyList(from: Data(contentsOf: bundle.appending(path: "Contents/Info.plist")), format: nil) as? [String: Any])
        }
        var (own, its) = (try info(helperInApp), try info(copy))
        #expect(its["CFBundleVersion"] as? String == "1000")
        for key in ["CFBundleVersion", "KuvoHelperKeepsMachine", "KuvoHelperRenews"] { own[key] = nil }
        its["CFBundleVersion"] = nil
        #expect(NSDictionary(dictionary: own).isEqual(to: its), "the same names, icon and words")
        #expect(BoxHelperBundle.identifier(of: copy) == Self.helperID)
        #expect(DesktopApp.pick(registered: nil, copies: [copy], app: Self.app, trusted: { _ in true }) == nil, "never taken for the app")
    }

    @Test func theCopyInTheAppIsStartedBeforeTheListOpensOnlyWhereEveryoneCanReadIt() async throws {
        try standIns()
        // (A Mac's temporary folder is yours alone.)
        let shared = URL(filePath: "/private/tmp/kuvo-trial4-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: shared, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o755])
        defer { try? FileManager.default.removeItem(at: shared) }
        let app = shared.appending(path: "Kuvo.app")
        try FileManager.default.copyItem(at: appBundle, to: app)
        let (tools, called) = try standInLaunchd(running: [nil], kickstart: 0)
        let copy = HelperInApp.place(in: app)
        let opener = tools.appending(path: "open").path
        #expect(await HelperInApp.ask(in: app, helper: Self.helperID, opener: opener) == .asked)
        #expect(text(called) == "open -W -n -g -a \(copy.path) --args ask\n")
        // Asked, it asks macOS (here, says so) and ends, with nothing started.
        #expect(try Self.ran(BoxHelperBundle.executable(of: copy).path, ["ask"], environment: ["HOME": home.path, "KUVO_TEST_UNINSTALL_TOOLS": tools.path]).status == 0)
        #expect(text(called).split(separator: "\n").last == "open asked")
        // Kuvo.app where only you can read it, another program in its place, or none: never started.
        try write(called, "")
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: shared.path)
        #expect(await HelperInApp.ask(in: app, helper: Self.helperID, opener: opener) == .onlyYours)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: shared.path)
        #expect(await HelperInApp.ask(in: app, helper: "run.kuvo.code.other.box", opener: opener) == .notKuvos)
        #expect(await HelperInApp.ask(in: shared.appending(path: "None.app"), helper: Self.helperID, opener: opener) == .missing)
        #expect(text(called) == "")
        // One that doesn't end is given up on.
        let hangs = tools.appending(path: "hangs")
        try write(hangs, "#!/bin/sh\nexec sleep 30\n", executable: true)
        let began = Date()
        guard case .failed = await HelperInApp.ask(in: app, helper: Self.helperID, opener: hangs.path, limit: .milliseconds(300)) else { Issue.record("it's said to have asked"); return cleanUp() }
        #expect(Date().timeIntervalSince(began) < 10)
        cleanUp()
    }

    /// macOS knows the copy only once that has asked, so nothing goes on before it has, and what kept it
    /// from asking is said to the box.
    @Test @MainActor func anAskWaitsForTheCopyInTheAppAndSaysWhatBecameOfIt() async throws {
        let shared = URL(filePath: "/private/tmp/kuvo-trial4-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: shared, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o755])
        defer { try? FileManager.default.removeItem(at: shared) }
        let app = shared.appending(path: "Kuvo.app")
        try FileManager.default.copyItem(at: appBundle, to: app)
        let host = BoxHelperHost(home: box, keychain: keychain, prefix: Self.helperID, app: Self.app)
        defer { host.stop(); cleanUp() }
        let order = folder.appending(path: "order"), opener = folder.appending(path: "open")
        host.opener = opener.path
        host.askPermission = { kind in
            let before = (try? String(contentsOf: order, encoding: .utf8)) ?? ""
            try? Data("\(before)own \(kind.rawValue)\n".utf8).write(to: order)
        }
        try await host.start()
        func ask(_ app: URL) async throws -> [String: Any]? {
            try? FileManager.default.removeItem(at: order)
            let answer = try await post(json(host.file), "/permissions/ask", ["permission": "accessibility", "app": app.path])
            #expect(answer.status == 200)
            return answer.json["copy"] as? [String: Any]
        }
        // (As `open` is: back once the program is started, or, told to wait (-W), once it has ended.)
        try write(opener, """
        #!/bin/sh
        asks() { sleep 1; echo copy >> '\(order.path)'; }
        for word in "$@"; do [ "$word" != -W ] || { asks; exit 0; }; done
        asks > /dev/null 2>&1 &
        """, executable: true)
        let asked = try await ask(app)
        #expect(asked?["state"] as? String == "asked")
        until { text(order).split(separator: "\n").count == 2 }
        #expect(text(order) == "copy\nown accessibility\n")
        // It can't be opened: said, in macOS's words, and Kuvo Helper still asks for itself.
        try write(opener, "#!/bin/sh\necho 'The application cannot be opened: -10810' >&2\nexit 1\n", executable: true)
        let failed = try await ask(app)
        #expect(failed?["state"] as? String == "failed" && (failed?["why"] as? String)?.contains("-10810") == true)
        #expect(text(order) == "own accessibility\n")
        // None that macOS could list for everyone: never opened, and said which.
        let missing = try await ask(shared.appending(path: "None.app"))
        #expect(missing?["state"] as? String == "missing")
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: shared.path)
        let mine = try await ask(app)
        #expect(mine?["state"] as? String == "private")
        #expect(text(order) == "own accessibility\n")
    }

    @Test func itSaysWhatMacOSAllowsItInAProcessOfItsOwn() throws {
        let said = folder.appending(path: "allowed")
        try write(said, "accessibility")
        let ran = try helper(["permissions", "--test-permissions-file", said.path])
        #expect(ran.status == 0)
        let answer = try #require(try JSONSerialization.jsonObject(with: Data(ran.output.utf8)) as? [String: Bool])
        #expect(answer == ["screenRecording": false, "accessibility": true, "fullDiskAccess": false])
    }

    // MARK: kuvo-keys, the hand-over

    /// `kuvo-keys`, as the release's script built and signed it (as the test's Kuvo).
    private var keysTool: URL { folder.appending(path: "built/kuvo-keys") }

    /// One run of it, for the test's app, in the test's keychain.
    private func keys(_ arguments: [String]) throws -> Ran {
        try Self.ran(keysTool.path, arguments + ["--test-app", Self.app] + own, environment: ["HOME": home.path, "PATH": "/usr/bin:/bin"])
    }

    /// The box's move under way, its lock held by `holder` (this test, which runs `kuvo-keys` as the
    /// move does), and the helper its release brought, in the box.
    private func moving(heldBy holder: pid_t = getpid()) throws -> URL {
        try write(box.appending(path: "updates/rehome/lock/pid"), "\(holder)")
        let released = box.appending(path: "updates/install/release/bin").appending(path: BoxHelperBundle.bundleName)
        if !FileManager.default.fileExists(atPath: released.path) {
            try FileManager.default.createDirectory(at: released.deletingLastPathComponent(), withIntermediateDirectories: true)
            #expect(try Self.ran("/usr/bin/ditto", [helperInApp.path, released.path]).status == 0)
        }
        return released
    }

    private func said(_ ran: Ran) -> [String: Any] {
        (try? JSONSerialization.jsonObject(with: Data(ran.output.utf8)) as? [String: Any]) ?? [:]
    }

    @Test func kuvoKeysHandsTheAppsItemsToTheHelperAndTakesTheAppsAwayOnceOwed() throws {
        defer { cleanUp() }
        addOriginals(madeBy: keysTool)
        let released = try moving()
        let signature = try Self.ran("/usr/bin/codesign", ["-d", "--verbose=2", keysTool.path])
        #expect(signature.errors.contains("Identifier=\(Self.app)\n"), "signed as Kuvo itself, which is what its items go by")
        #expect(signature.errors.contains("runtime"))
        let copied = try keys(["copy", "--helper", released.path])
        #expect(copied.status == 0, "\(copied.status) \(copied.output) \(copied.errors)")
        #expect(said(copied)["copied"] as? Int == 6)
        #expect(try move.journal()?.state == .copied)
        // The helper reads every copy; the app's own are as they were.
        #expect(try helper(["keys", "check"]).status == 0)
        #expect(keychain.items("\(Self.app).integrations")?.map(\.account) == ["KUVO_KEY_GITHUB_TOKEN"])
        // Asked again with its copies there: refused, said in a word the move reads.
        let again = try keys(["copy", "--helper", released.path])
        #expect(again.status == 1)
        #expect(said(again)["reason"] as? String == "journal")
        // Owed once the move cleared the old place: the app's own go, the helper's stay.
        let deleted = try keys(["delete-originals"])
        #expect(deleted.status == 0, "\(deleted.errors)")
        for service in KeychainMove.services {
            #expect(keychain.items("\(Self.app).\(service)") == [], "no original left in \(service)")
        }
        #expect(try move.journal()?.state == .settled)
        #expect(try helper(["keys", "check"]).status == 0)
        #expect(try keys(["delete-originals"]).status == 0, "settled already: done")
    }

    @Test func kuvoKeysGivesTheKeysOnlyToKuvoHelperItself() throws {
        defer { cleanUp() }
        addOriginals(madeBy: keysTool)
        let released = try moving()
        // Where the move's release is: another program (a copy of the app), a helper changed since it
        // was signed, one in a folder others may write to, and one others may write into. Elsewhere,
        // where something could put another in its place: Kuvo Helper itself outside the box (and a
        // link to it from inside), and in the box where a session's own folders are. And none named.
        let other = box.appending(path: "updates/install/other/Kuvo.app")
        let changed = box.appending(path: "updates/install/changed/\(BoxHelperBundle.bundleName)")
        let open = box.appending(path: "updates/install/open/\(BoxHelperBundle.bundleName)")
        for (from, to) in [(appBundle, other), (released, changed), (released, open)] {
            try FileManager.default.createDirectory(at: to.deletingLastPathComponent(), withIntermediateDirectories: true)
            #expect(try Self.ran("/usr/bin/ditto", [from.path, to.path]).status == 0)
        }
        try write(changed.appending(path: "Contents/Resources/extra"), "changed")
        try FileManager.default.setAttributes([.posixPermissions: 0o777], ofItemAtPath: open.deletingLastPathComponent().path)
        let loose = box.appending(path: "updates/install/loose/\(BoxHelperBundle.bundleName)")
        let session = box.appending(path: "data/worktree/\(BoxHelperBundle.bundleName)")
        for to in [loose, session] {
            try FileManager.default.createDirectory(at: to.deletingLastPathComponent(), withIntermediateDirectories: true)
            #expect(try Self.ran("/usr/bin/ditto", [released.path, to.path]).status == 0)
        }
        try FileManager.default.setAttributes([.posixPermissions: 0o777], ofItemAtPath: loose.appending(path: "Contents/MacOS").path)
        let link = box.appending(path: "updates/install/link.app")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: helperInApp)
        for arguments in [["copy", "--helper", other.path], ["copy", "--helper", changed.path], ["copy", "--helper", open.path], ["copy", "--helper", loose.path],
                          ["copy", "--helper", helperInApp.path], ["copy", "--helper", link.path], ["copy", "--helper", session.path], ["copy"], ["copy", "--helper", "Kuvo Helper.app"]] {
            let refused = try keys(arguments)
            #expect(refused.status == 2, "\(arguments): \(refused.output)")
        }
        #expect(try move.journal() == nil, "nothing journaled, nothing made")
        for service in KeychainMove.services { #expect(keychain.items("\(Self.helperID).\(service)") == []) }
        // Nothing to take away before a copy was made.
        let early = try keys(["delete-originals"])
        #expect(early.status == 1)
        #expect(keychain.items("\(Self.app).phone-link")?.count == 3)
    }

    @Test func kuvoKeysDoesNothingButForTheBoxsMoveThatRunsIt() throws {
        defer { cleanUp() }
        addOriginals(madeBy: keysTool)
        #expect(try Self.ran("/usr/bin/security", ["add-internet-password", "-a", "ada", "-s", "github.com", "-c", "KUVO", "-w", "hunter2", "-A", keychainFile.path]).status == 0)
        let released = try moving()
        try FileManager.default.removeItem(at: box.appending(path: "updates/rehome/lock"))
        // No move under way, a lock left by one that's gone (its number no one's now), and a move
        // under way that isn't what runs it (here, launchd's number): nothing, whatever's asked.
        let gone = Process()
        gone.executableURL = URL(filePath: "/usr/bin/true")
        try gone.run()
        gone.waitUntilExit()
        // (Last: this test's own number on a lock written before this test's process began, as a
        // move that was killed leaves one, and another process gets its number.)
        for (holder, written) in [(nil, nil), (gone.processIdentifier, nil), (1, nil), (getpid(), Date(timeIntervalSince1970: 1_000_000_000))] as [(pid_t?, Date?)] {
            if let holder { _ = try moving(heldBy: holder) }
            if let written { try FileManager.default.setAttributes([.modificationDate: written], ofItemAtPath: box.appending(path: "updates/rehome/lock/pid").path) }
            for arguments in [["copy", "--helper", released.path], ["delete-originals"], ["passwords"], ["password-count"]] {
                let refused = try keys(arguments)
                #expect(refused.status == 2, "\(String(describing: holder)) \(arguments): \(refused.output)")
                #expect(refused.errors.contains("only for this Mac’s box’s move"))
            }
        }
        #expect(try move.journal() == nil)
        for service in KeychainMove.services { #expect(keychain.items("\(Self.helperID).\(service)") == []) }
        #expect(keychain.items("\(Self.app).phone-link")?.count == 3)
        #expect(!FileManager.default.fileExists(atPath: box.appending(path: "updates/rehome/passwords.json").path))
    }

    @Test func kuvoKeysSaysItemsAnEarlierBoxLeftInAWordTheMoveReads() throws {
        defer { cleanUp() }
        addOriginals(madeBy: keysTool)
        #expect(keychain.add("\(Self.helperID).integrations", "KUVO_KEY_GITHUB_TOKEN", Data("ghp_old".utf8), label: nil, trusting: [helperInApp]) == errSecSuccess)
        let released = try moving()
        let refused = try keys(["copy", "--helper", released.path])
        #expect(refused.status == 1)
        #expect(said(refused)["reason"] as? String == "leftovers")
        #expect((said(refused)["error"] as? String)?.contains("integrations/KUVO_KEY_GITHUB_TOKEN") == true)
        #expect(try move.journal() == nil)
    }

    /// An earlier Kuvo Code signed differently made the items (a Developer ID build, then an Apple
    /// Development one): unlocked, macOS keeps them from `kuvo-keys` until you allow it. Said as
    /// that (`not-allowed`, and what macOS said, for the move's log), never as a locked Keychain,
    /// and nothing's left made. (A test's build never asks: no one is there to answer.)
    @Test func kuvoKeysSaysItemsMacOSKeepsFromItAsNotAllowedNeverAsLocked() throws {
        defer { cleanUp() }
        addOriginals(madeBy: URL(filePath: "/usr/bin/true"))
        let released = try moving()
        #expect(!keychain.isLocked)
        let refused = try keys(["copy", "--helper", released.path])
        #expect(refused.status == 1, "\(refused.output) \(refused.errors)")
        #expect(said(refused)["reason"] as? String == "not-allowed")
        // (What macOS says for a program an item doesn't name, with no one to ask: here
        // `errSecAuthFailed`; `errSecInteractionNotAllowed` where it would have asked.)
        #expect([Int(errSecAuthFailed), Int(errSecInteractionNotAllowed)].contains(said(refused)["status"] as? Int ?? 0), "\(refused.output)")
        #expect((said(refused)["error"] as? String)?.contains("locked") == false)
        // What it made before it stopped stays journaled for the helper's `uncopy`, as any stop's does.
        #expect(try move.journal()?.state == .copying)
        #expect(try helper(["keys", "uncopy"]).status == 0)
        for service in KeychainMove.services { #expect(keychain.items("\(Self.helperID).\(service)") == []) }
        #expect(keychain.items("\(Self.app).phone-link")?.count == 3)
    }

    @Test func kuvoKeysSaysTheSignInsKuvoCodeKeptBeforeTheVaultDownAPipeAndWritesThemNowhere() throws {
        defer { cleanUp() }
        // As 0.7 saved them (internet passwords marked 'KUVO'), and one of something else's.
        func add(_ host: String, _ account: String, _ password: String, creator: String) throws {
            let added = try Self.ran("/usr/bin/security", ["add-internet-password", "-a", account, "-s", host, "-c", creator, "-w", password, "-A", keychainFile.path])
            #expect(added.status == 0, "\(added.errors)")
        }
        try add("github.com", "ada", "hunter2", creator: "KUVO")
        try add("example.org", "", "pass word", creator: "KUVO")
        try add("other.example", "eve", "theirs", creator: "OTHR")
        _ = try moving()
        let counted = try keys(["password-count"])
        #expect(counted.status == 0)
        #expect(said(counted)["count"] as? Int == 2)
        #expect(said(counted)["logins"] == nil)
        let handed = try keys(["passwords"])
        #expect(handed.status == 0, "\(handed.errors)")
        let told = said(handed)
        #expect(told["v"] as? Int == 1)
        let logins = try #require(told["logins"] as? [[String: Any]])
        #expect(logins.map { "\($0["host"] as? String ?? "") \($0["account"] as? String ?? "") \($0["password"] as? String ?? "")" } == ["example.org  pass word", "github.com ada hunter2"])
        #expect(logins.allSatisfy { $0["modified"] is Int })
        // Nowhere but the pipe: no file in the box's home holds them.
        #expect(!FileManager.default.fileExists(atPath: box.appending(path: "updates/rehome/passwords.json").path))
        #expect(!handed.errors.contains("hunter2"))
        // The Keychain's own stay as they are.
        #expect(try Self.ran("/usr/bin/security", ["find-internet-password", "-s", "github.com", keychainFile.path]).status == 0)
    }

    // MARK: Its bundle, and opening it

    @Test func itsBundleIsKuvoHelperSignedWithTheAppsIconAndWhatMacOSAsks() throws {
        defer { cleanUp() }
        let info = try #require(NSDictionary(contentsOf: helperInApp.appending(path: "Contents/Info.plist")) as? [String: Any])
        #expect(info["CFBundleIdentifier"] as? String == Self.helperID)
        #expect(info["CFBundleName"] as? String == "Kuvo Helper")
        #expect(info["CFBundleDisplayName"] as? String == "Kuvo Helper", "what Login Items and macOS's questions say")
        #expect(info["CFBundleExecutable"] as? String == "Kuvo Helper")
        #expect(helperInApp.lastPathComponent == "Kuvo Helper.app")
        #expect(info["LSUIElement"] as? Bool == true)
        // That it leaves by itself for a new build of it, in plain XML as the box reads it.
        #expect(info["KuvoHelperRenews"] as? Bool == true)
        #expect(text(helperInApp.appending(path: "Contents/Info.plist")).contains("<key>KuvoHelperRenews</key>\n\t<true/>"))
        #expect(info["CFBundleShortVersionString"] as? String == "0.0.4")
        #expect(info["CFBundleVersion"] as? String == "4")
        // What macOS says as it asks, in the helper's own words (no app's are read).
        for key in ["NSCalendarsFullAccessUsageDescription", "NSRemindersFullAccessUsageDescription", "NSMicrophoneUsageDescription", "NSAppleEventsUsageDescription"] {
            #expect((info[key] as? String)?.isEmpty == false, "\(key)")
        }
        #expect(text(helperInApp.appending(path: "Contents/Resources/AppIcon.icns")) == "icon")
        let signature = try Self.ran("/usr/bin/codesign", ["-d", "--verbose=2", "--entitlements", "-", helperInApp.path])
        #expect(signature.errors.contains("Identifier=\(Self.helperID)"))
        #expect(signature.errors.contains("runtime"), "the hardened runtime, as notarizing asks")
        #expect(signature.output.contains("com.apple.security.personal-information.calendars"))
        #expect(signature.output.contains("com.apple.security.device.audio-input"), "the microphone, as the app's keeper has it")
        #expect(signature.output.contains("com.apple.security.automation.apple-events"), "other apps, for an agent's osascript")
        #expect(BoxHelperBundle.isGenuine(helperInApp, identifier: Self.helperID, signer: .adHoc, adHocMatch: true))
        #expect(!BoxHelperBundle.isGenuine(helperInApp, identifier: Self.helperID, signer: .adHoc), "ad hoc, only what's proved this very build")
        #expect(!BoxHelperBundle.isGenuine(helperInApp, identifier: Self.helperID, signer: nil), "nothing when who signed this can't be told")
        #expect(!BoxHelperBundle.isGenuine(helperInApp, identifier: "run.kuvo.code.trial4.other", signer: .adHoc, adHocMatch: true))
        #expect(!BoxHelperBundle.isGenuine(helperInApp, identifier: Self.helperID, signer: .team("ABCDE12345")), "another team's isn't")
    }
}
