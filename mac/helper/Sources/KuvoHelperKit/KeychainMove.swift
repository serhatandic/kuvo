#if os(macOS)
import Foundation
import Security

/// A Mac's box's Keychain items, as they go from the app to the box's helper when the box moves to
/// a home of its own, and back (#333 piece 4; KuvoLink's PROTOCOL.md, "This Mac's box: its
/// helper"). The values never change, only who reads them, so the box stays the same box to every
/// phone, machine and peer.
///
/// - The app's keeper (the app's own program, in each original's list) copies each item under the
///   helper's names (`<helper ID>.phone-link`, …), made trusting only the helper (`copy`). The copies
///   are journaled first (`updates/rehome/keychain.json`, in the folder the move keeps and never
///   moves), so whatever stops part way can take them away again.
/// - Only a program an item names may delete it, so taking the copies away again (the move went
///   back, `uncopy`) is the helper's, in a short run of its own.
/// - The originals go only once the move can't go back (`deleteOriginals`, the step the move owes
///   the app's program after it cleared the old place), each once its copy is there.
/// - Moving back, the helper makes the originals again, trusting the app, then takes its own away
///   (`back`): every item it has, those made since the move too.
public struct KeychainMove: Sendable {
    /// The services a box's items are in, after the bundle ID: its link's keys, its integrations'
    /// keys, and its vault.
    public static let services = ["phone-link", "integrations", "vault"]

    /// What's copied, and how far it got.
    public struct Journal: Codable, Equatable, Sendable {
        public enum State: String, Codable, Sendable {
            /// The copies are being made: each listed may be there.
            case copying
            /// All made: the originals stay until the move can't go back.
            case copied
            /// The originals are being taken away (the move can't go back): the copies stay, whatever
            /// asks.
            case settling
            /// The originals are gone: the helper's copies are the box's items.
            case settled
            /// Moving back: the originals are being made again from the helper's.
            case returning
        }

        public var v = 1
        public var state: State
        /// The originals' prefix (the app's bundle ID) and the copies' (the helper's).
        public var app: String
        public var helper: String
        public var items: [Entry]
    }

    /// One item: its service (after the prefix) and account.
    public struct Entry: Codable, Hashable, Sendable {
        public var service: String
        public var account: String
        public var label: String?
        /// The box's own already, under the helper's names: the app has none of it, so nothing was
        /// copied over it and going back never takes it away (absent: a copy of the app's).
        public var kept: Bool?

        public init(service: String, account: String, label: String? = nil, kept: Bool? = nil) {
            self.service = service
            self.account = account
            self.label = label
            self.kept = kept
        }

        /// How it's named in `box/keychain.json` and the journal's words: `phone-link/key`.
        public var name: String { "\(service)/\(account)" }
    }

    public enum Failure: LocalizedError, Equatable {
        /// The Keychain is locked: nothing was read or changed (it's never asked to be unlocked).
        case locked(String)
        /// The Keychain wouldn't list or give out an item (what it said: unlocked, this is most often
        /// `errSecInteractionNotAllowed`, macOS would have asked whether this program may use it).
        case refused(String, OSStatus)
        /// An interactive authorization question was cancelled or refused.
        case denied(String, OSStatus)
        /// An item couldn't be made, or taken away.
        case unchanged(String, OSStatus)
        /// A copy the originals can't go without isn't there.
        case copyMissing(String)
        /// Moving back while the app's own items are still there (their deletion is owed first).
        case originalsRemain(String)
        /// The journal says otherwise (`state`), or there's none.
        case journal(String)
        /// Items under the helper's names that no move of this one's made (left by a box removed or
        /// set aside): never taken for copies of what the app has now.
        case leftovers(String)

        public var errorDescription: String? {
            switch self {
            case .locked(let item): "Your Keychain is locked, so \(item) wasn’t read or changed."
            case .refused(let item, let status), .denied(let item, let status): "Your Keychain didn’t give out \(item) (OSStatus \(status))."
            case .unchanged(let item, let status): "Your Keychain didn’t take the change to \(item) (\(status))."
            case .copyMissing(let item): "The box’s copy of \(item) isn’t in your Keychain, so the app’s stays."
            case .originalsRemain(let item): "Kuvo Code’s own \(item) is still in your Keychain: it goes before the box moves back."
            case .journal(let why): why
            case .leftovers(let item): "Your Keychain already has \(item) for this Mac’s box, from an earlier box: the app’s keys aren’t copied over it."
            }
        }
    }

    let keychain: HostKeychain
    /// The box's home (`~/.kuvo-code`, a test's own).
    let home: URL
    /// The originals' prefix (the app's bundle ID), and the copies' (the helper's).
    let app: String
    let helper: String

    public init(keychain: HostKeychain = HostKeychain(), home: URL, app: String, helper: String) {
        precondition(app != helper, "the copies are named apart from the originals")
        self.keychain = keychain
        self.home = home
        self.app = app
        self.helper = helper
    }

    /// The journal, in the folder the move keeps (`updates/rehome`), made first and never moved.
    public var journalFile: URL { home.appending(path: "updates/rehome/keychain.json") }

    /// Whether the box's move into this home is done (`updates/rehome/state.json`: `done`, `move`).
    public var moveIsDone: Bool {
        guard let data = try? Data(contentsOf: home.appending(path: "updates/rehome/state.json")),
              let state = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return false }
        return state["state"] as? String == "done" && state["way"] as? String == "move"
    }

    public func journal() throws -> Journal? {
        guard let data = try? Data(contentsOf: journalFile) else { return nil }
        do {
            return try JSONDecoder().decode(Journal.self, from: data)
        } catch {
            throw Failure.journal("The box’s Keychain journal can’t be read: \(error.localizedDescription)")
        }
    }

    /// Written whole and to the disk before anything it says is done.
    func write(_ journal: Journal) throws {
        try PrivateFile.write(try JSONEncoder().encode(journal), to: journalFile)
    }

    private func forgetJournal() throws {
        do {
            try FileManager.default.removeItem(at: journalFile)
        } catch CocoaError.fileNoSuchFile {}
    }

    /// The app's keeper's: every original copied under the helper's names, trusting only the helper
    /// (`trusting`: the helper's bundle the app carries; the copy installed in the box's `bin` has
    /// the same signature, which is what the list goes by). Journaled before any is made. It never
    /// takes an item already under the helper's names for a copy of what the app has now (it can't
    /// read one to tell): one the app has its own of refuses it (the helper's `clearLeftovers`
    /// sets it aside first), and so does any journal left by an earlier try, however far it got
    /// (`copying` or `copied`: the helper's `uncopy` first, then copy afresh). One the app has none
    /// of is the box's own (made by an earlier box, or the only copy left once a finished move took
    /// the app's away): journaled as kept, as it is. Says how many there are.
    ///
    /// `askingIfNeeded`: each original's read may ask you whether this program may use it (one an
    /// earlier Kuvo Code signed differently made, `kuvo-keys` in a release); otherwise refused.
    @discardableResult
    public func copy(trusting helperBundle: URL, askingIfNeeded: Bool = false) throws -> Int {
        let earlier = try journal()
        switch earlier?.state {
        case .settled?, .settling?: return earlier?.items.count ?? 0
        case .copying?, .copied?: throw Failure.journal("An earlier try’s copies of the app’s keys are still there: they’re taken away first.")
        case .returning?: throw Failure.journal("The box is moving back: its keys aren’t copied again until that’s done.")
        case nil: break
        }
        // (Locked, it would ask you to unlock it: the move waits instead.)
        guard !keychain.isLocked else { throw Failure.locked(app) }
        var entries: [Entry] = []
        for service in Self.services {
            let originals = try listed("\(app).\(service)")
            entries += originals.map { Entry(service: service, account: $0.account, label: $0.label) }
            for item in try listed("\(helper).\(service)") {
                guard !Self.isOriginal(service, item.account, among: originals) else { throw Failure.leftovers("\(service)/\(item.account)") }
                entries.append(Entry(service: service, account: item.account, label: item.label, kept: true))
            }
        }
        // Each one it will make, listed before any is: whatever stops part way takes them all away.
        try write(Journal(state: .copying, app: app, helper: helper, items: entries))
        for entry in entries where entry.kept != true {
            let data: Data
            switch keychain.read("\(app).\(entry.service)", entry.account, askingIfNeeded: askingIfNeeded) {
            case .found(let found): data = found
            // (Gone meanwhile: nothing to copy.)
            case .missing: continue
            case .refused(let status): throw refusal(entry.name, status)
            }
            let status = keychain.add("\(helper).\(entry.service)", entry.account, data, label: entry.label, trusting: [helperBundle])
            guard status == errSecSuccess else { throw status == errSecDuplicateItem ? Failure.leftovers(entry.name) : Failure.unchanged(entry.name, status) }
        }
        try write(Journal(state: .copied, app: app, helper: helper, items: entries))
        return entries.count
    }

    /// The helper's (the copies trust it alone, and only a program an item trusts may delete it):
    /// each journaled copy taken away, then the journal, after a move that went back before it
    /// cleared the old place (`copying`, `copied`). The originals are never touched. (One gone
    /// meanwhile was taken away on purpose, as the box ran in the app's folder again: nothing of ours
    /// deletes an original before `settling`, which this refuses.) A Keychain that can't say what's
    /// there (locked) changes nothing.
    public func uncopy() throws {
        guard let journal = try journal() else { return }
        // (The move done, the copies are the box's keys, changed since perhaps: never taken away.)
        guard journal.state == .copying || journal.state == .copied, !moveIsDone else {
            throw Failure.journal("The box’s keys were moved already: its copies stay.")
        }
        guard !keychain.isLocked else { throw Failure.locked(helper) }
        // (One it kept was the box's before the move: it stays the box's.)
        for entry in journal.items where entry.kept != true {
            guard try isThere("\(helper).\(entry.service)", entry.account, entry.name) else { continue }
            let status = keychain.delete("\(helper).\(entry.service)", entry.account)
            guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure.unchanged(entry.name, status) }
        }
        try forgetJournal()
    }

    /// What `clearLeftovers` did: the items it set aside (under `aside`, before each service), and
    /// those it left as the box's own.
    public struct Cleared: Equatable, Sendable {
        public var aside: String
        public var setAside: [String] = []
        public var kept: [String] = []
    }

    /// The helper's: what's under its names with no move of this box's behind it (no journal), left
    /// by an earlier box (removed, or set aside), where the app has its own of it, so the box can
    /// move: each set aside under a dated name (`<helper ID>.earlier-<time>.<service>`, the same
    /// account and value), never deleted, so the box that left it can be put back. One the app has
    /// none of is kept where it is (the box's own: `copy` takes it as it is). Says which.
    public func clearLeftovers(at time: Date = Date()) throws -> Cleared {
        guard try journal() == nil else { throw Failure.journal("A move of this box’s keys is under way or done: its items stay.") }
        // (A box in this home that has had keys of its own: they're its, whatever the app has.)
        guard !FileManager.default.fileExists(atPath: home.appending(path: "box/keychain.json").path(percentEncoded: false)) else {
            throw Failure.journal("This box has keys of its own: they stay.")
        }
        guard !keychain.isLocked else { throw Failure.locked(helper) }
        var cleared = Cleared(aside: Self.earlier(time))
        let aside = "\(helper).\(cleared.aside)"
        for service in Self.services {
            let originals = try listed("\(app).\(service)")
            for item in try listed("\(helper).\(service)") {
                let name = "\(service)/\(item.account)"
                guard Self.isOriginal(service, item.account, among: originals) else {
                    cleared.kept.append(name)
                    continue
                }
                switch keychain.read("\(helper).\(service)", item.account) {
                case .found(let data):
                    let status = keychain.add("\(aside).\(service)", item.account, data, label: item.label)
                    // (Set aside already by a try that stopped before the delete.)
                    let made = status == errSecSuccess || (status == errSecDuplicateItem && keychain.read("\(aside).\(service)", item.account).data == data)
                    guard made else { throw Failure.unchanged(name, status) }
                case .missing: continue
                case .refused(let status): throw refusal(name, status)
                }
                let status = keychain.delete("\(helper).\(service)", item.account)
                guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure.unchanged(name, status) }
                cleared.setAside.append(name)
            }
        }
        return cleared
    }

    /// Whether the app has its own of the helper's item `account` in `service`. A link's keys are
    /// one identity: with any of the app's, every one of the helper's is another identity's.
    static func isOriginal(_ service: String, _ account: String, among originals: [HostKeychain.Item]) -> Bool {
        service == "phone-link" ? !originals.isEmpty : originals.contains { $0.account == account }
    }

    /// The services' prefix for items set aside at `time` (`earlier-2026-11-27T09-30-00Z`).
    static func earlier(_ time: Date) -> String {
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.timeZone = TimeZone(identifier: "UTC")
        format.dateFormat = "yyyy-MM-dd'T'HH-mm-ss'Z'"
        return "earlier-\(format.string(from: time))"
    }

    /// The helper's, as the move checks it: the journaled copies it can't read (none: all well).
    public func unreadable() throws -> [String] {
        guard let journal = try journal(), [.copied, .settling, .settled].contains(journal.state) else {
            throw Failure.journal("There are no copies of the box’s keys to check.")
        }
        return journal.items.filter { keychain.read("\(helper).\($0.service)", $0.account).data == nil }.map(\.name)
    }

    /// What the helper asking can read of the box's own items, each read and let go of (`keys
    /// readable`): whether the Keychain is `locked`, when nothing can be told yet, and what it was
    /// `refused`, by name, with what macOS said. An update's trial asks it of the release it tries.
    public func readable() -> (locked: Bool, refused: [String: OSStatus]) {
        var refused: [String: OSStatus] = [:]
        for service in Self.services {
            switch keychain.list("\(helper).\(service)") {
            case .items(let items):
                for item in items {
                    if case .refused(let status) = keychain.read("\(helper).\(service)", item.account) { refused["\(service)/\(item.account)"] = status }
                }
            case .refused(let status): refused[service] = status
            }
        }
        return (keychain.isLocked, refused)
    }

    /// The app's keeper's, owed once the move cleared the old place: each original taken away,
    /// once its copy is there, so an older Kuvo Code can't find them and run a second box as this
    /// one. Said in the journal before the first goes (`settling`, which nothing undoes); gone
    /// already, it's done.
    public func deleteOriginals() throws {
        guard var journal = try journal() else { throw Failure.journal("There are no copies of the box’s keys, so the app’s stay.") }
        if journal.state == .settled { return }
        guard journal.state == .copied || journal.state == .settling else { throw Failure.journal("The box’s keys weren’t all copied, so the app’s stay.") }
        guard !keychain.isLocked else { throw Failure.locked(app) }
        for entry in journal.items {
            // (One gone since it was copied, with its original, is gone.)
            let original = keychain.exists("\(app).\(entry.service)", entry.account)
            guard original != false else { continue }
            guard keychain.exists("\(helper).\(entry.service)", entry.account) == true else { throw Failure.copyMissing(entry.name) }
        }
        journal.state = .settling
        try write(journal)
        for entry in journal.items {
            let status = keychain.delete("\(app).\(entry.service)", entry.account)
            guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure.unchanged(entry.name, status) }
        }
        journal.state = .settled
        try write(journal)
    }

    /// The helper's, before it goes as the box moves back: every item it has (made since the move
    /// too) made again under the app's names, trusting the app at `appBundle`, then its own taken
    /// away, and the journal with them. The app's own still there (their deletion still owed) stop
    /// it: it changes nothing then.
    public func back(trusting appBundle: URL) throws {
        var entries: [Entry] = []
        for service in Self.services {
            entries += try listed("\(helper).\(service)").map { Entry(service: service, account: $0.account, label: $0.label) }
        }
        // The app-owned host reads the three historical accounts. If the helper
        // rotated identity, expand its atomic value before publishing any of them.
        var rotated: [String: Data] = [:]
        if entries.contains(where: { $0.service == "phone-link" && $0.account == "key" }) {
            switch keychain.read("\(helper).phone-link", "key") {
            case .found(let data) where !LinkIdentityRotation.isLegacy(data, in: keychain, service: "\(helper).phone-link"):
                guard let identity = LinkIdentityRotation.read(data) else {
                    throw Failure.journal("This Mac’s renewed link identity could not be read.")
                }
                rotated = identity.parts
                for account in rotated.keys.sorted() where !entries.contains(where: { $0.service == "phone-link" && $0.account == account }) {
                    entries.append(Entry(service: "phone-link", account: account, label: "Kuvo Code phone link"))
                }
                // The app receives the raw keys, not the marker used for the helper's envelope.
                entries = entries.map { entry in
                    guard entry.service == "phone-link", rotated[entry.account] != nil else { return entry }
                    return Entry(service: entry.service, account: entry.account, label: "Kuvo Code phone link")
                }
            case .refused(let status):
                throw refusal("phone-link/key", status)
            case .found, .missing:
                break
            }
        }
        let journaled = (try journal())?.items ?? []
        if (try journal())?.state != .returning {
            for entry in entries where keychain.exists("\(app).\(entry.service)", entry.account) != false {
                throw Failure.originalsRemain(entry.name)
            }
        }
        // Listed before any is made, with those the move copied: a stop part way finishes forward.
        let alreadyJournaled = Set(journaled.map(\.name))
        let listed = journaled + entries.filter { !alreadyJournaled.contains($0.name) }
        try write(Journal(state: .returning, app: app, helper: helper, items: listed))
        for entry in entries {
            let data: Data
            if entry.service == "phone-link", let value = rotated[entry.account] {
                data = value
            } else {
                switch keychain.read("\(helper).\(entry.service)", entry.account) {
                case .found(let found): data = found
                case .missing: continue
                case .refused(let status): throw refusal(entry.name, status)
                }
            }
            let status = keychain.add("\(app).\(entry.service)", entry.account, data, label: entry.label, trusting: [appBundle])
            // (Made before it stopped part way.)
            guard status == errSecSuccess || status == errSecDuplicateItem else { throw Failure.unchanged(entry.name, status) }
        }
        for entry in entries {
            let status = keychain.delete("\(helper).\(entry.service)", entry.account)
            guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure.unchanged(entry.name, status) }
        }
        try forgetJournal()
    }

    /// The items of `service`, or why the Keychain wouldn't list them (locked, or what it said).
    private func listed(_ service: String) throws -> [HostKeychain.Item] {
        switch keychain.list(service) {
        case .items(let items): return items
        case .refused(let status): throw refusal(service, status)
        }
    }

    /// Whether an item is there, or why the Keychain wouldn't say.
    private func isThere(_ service: String, _ account: String, _ name: String) throws -> Bool {
        let status = keychain.look(service, account)
        switch status {
        case errSecSuccess: return true
        case errSecItemNotFound: return false
        default: throw refusal(name, status)
        }
    }

    private func refusal(_ item: String, _ status: OSStatus) -> Failure {
        .refusal(item, status, in: keychain)
    }
}
#endif
