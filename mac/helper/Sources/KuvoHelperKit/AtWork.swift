#if os(macOS)
import Foundation

/// What's at work in Kuvo on this Mac, as its box says it (`kuvo/box/at-work`, PROTOCOL.md "In the
/// menu bar"): facts only, which the menu bar item draws as they are. Nothing here decides anything
/// the box hasn't said.
public struct AtWork: Decodable, Equatable, Sendable {
    public struct Session: Decodable, Equatable, Sendable {
        public var id: String
        public var title: String?
        public var project: String?
        public var bot: String?

        public init(id: String, title: String? = nil, project: String? = nil, bot: String? = nil) {
            self.id = id
            self.title = title
            self.project = project
            self.bot = bot
        }

        /// Where it works, for the row's right side: project, bot, or both joined by a dot.
        public var place: String {
            [project, bot]
                .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
                .joined(separator: " · ")
        }
    }

    public struct Asking: Decodable, Equatable, Sendable {
        public var id: String
        public var title: String?
        public var project: String?
        public var bot: String?
        public var asks: String?

        public init(id: String, title: String? = nil, project: String? = nil, bot: String? = nil, asks: String? = nil) {
            self.id = id
            self.title = title
            self.project = project
            self.bot = bot
            self.asks = asks
        }

        public var place: String {
            [project, bot]
                .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
                .joined(separator: " · ")
        }
    }

    public struct Waiting: Decodable, Equatable, Sendable {
        public var sessions: Int
        public var bots: Int
        public var queue: Int

        public init(sessions: Int, bots: Int, queue: Int) {
            self.sessions = sessions
            self.bots = bots
            self.queue = queue
        }
    }

    public struct Ring: Decodable, Equatable, Sendable {
        public var used: Double
        public var level: String
        /// Card tone as the box's card says it (`calm`, `warning`, `danger`, `unknown`), when sent.
        public var tone: String?
        /// Reset text as the box gives it (the helper never works out reset times itself).
        public var reset: String?

        public init(used: Double, level: String, tone: String? = nil, reset: String? = nil) {
            self.used = used
            self.level = level
            self.tone = tone
            self.reset = reset
        }

        /// What's left of this window (0 to 1).
        public var left: Double {
            min(max(1 - used, 0), 1)
        }
    }

    public struct Account: Decodable, Equatable, Sendable {
        public var service: String
        public var title: String
        public var short: Ring?
        public var long: Ring?
        /// Optional box-decided card fields when `kuvo/box/at-work` carries them.
        public var tone: String?
        public var reset: String?
        public var count: Int?
        public var ended: Bool?

        public init(
            service: String,
            title: String,
            short: Ring? = nil,
            long: Ring? = nil,
            tone: String? = nil,
            reset: String? = nil,
            count: Int? = nil,
            ended: Bool? = nil
        ) {
            self.service = service
            self.title = title
            self.short = short
            self.long = long
            self.tone = tone
            self.reset = reset
            self.count = count
            self.ended = ended
        }

        /// Whether this account has at least one ring with numbers (never draw an empty ring).
        public var hasNumbers: Bool { short != nil || long != nil }
    }

    public var applies: Bool
    public var working: Int
    public var sessions: [Session]
    public var asking: [Asking]
    public var waiting: Waiting
    public var background: Int
    public var busy: Bool
    public var rings: [Account]
    /// Every one of your computers, this one first (`computers`, #781); none from an older box.
    public var computers: [Computer]?

    public init(
        applies: Bool,
        working: Int,
        sessions: [Session],
        asking: [Asking],
        waiting: Waiting,
        background: Int,
        busy: Bool,
        rings: [Account],
        computers: [Computer]? = nil
    ) {
        self.applies = applies
        self.working = working
        self.sessions = sessions
        self.asking = asking
        self.waiting = waiting
        self.background = background
        self.busy = busy
        self.rings = rings
        self.computers = computers
    }

    /// One of your computers as the box says it: its key and name, whether it's this one, whether
    /// it's heard from, what's at work there and what waits on you (counted where it said), and
    /// the rings of the accounts signed in there.
    public struct Computer: Decodable, Equatable, Sendable {
        public var key: String
        public var name: String
        public var kind: String
        public var here: Bool?
        public var reach: String
        public var working: Int?
        public var sessions: [Session]
        public var waiting: Int?
        public var asking: [Asking]
        public var rings: [Account]

        public init(
            key: String,
            name: String,
            kind: String,
            here: Bool? = nil,
            reach: String,
            working: Int? = nil,
            sessions: [Session],
            waiting: Int? = nil,
            asking: [Asking],
            rings: [Account]
        ) {
            self.key = key
            self.name = name
            self.kind = kind
            self.here = here
            self.reach = reach
            self.working = working
            self.sessions = sessions
            self.waiting = waiting
            self.asking = asking
            self.rings = rings
        }

        public var isHere: Bool { here == true }
    }

    /// One line of the box's answer; nil for one this can't read (a newer box's may add fields,
    /// which are left as they are).
    public static func read(_ line: Data) -> AtWork? {
        try? JSONDecoder().decode(AtWork.self, from: line)
    }
}

/// How an account or window stands, matching the box card's tone (`calm`, `warning`, `danger`, `unknown`).
public enum AccountTone: String, Equatable, Sendable {
    case calm
    case warning
    case danger
    case unknown

    /// From the box card's tone word, or mapped from an older box's ring `level` word.
    public static func from(tone: String?, level: String?) -> AccountTone {
        if let tone {
            switch tone {
            case "calm": return .calm
            case "warning": return .warning
            case "danger": return .danger
            default: return .unknown
            }
        }
        switch level {
        case "calm": return .calm
        case "near": return .warning
        case "over": return .danger
        default: return .unknown
        }
    }

    var severity: Int {
        switch self {
        case .danger: return 0
        case .warning: return 1
        case .calm: return 2
        case .unknown: return 3
        }
    }
}

/// One tile in the panel's top usage row: an account on this Mac, or three or more accounts of one
/// agent grouped into one tile showing the emptiest (matching the app's `railOf`).
public struct UsageTile: Equatable, Sendable {
    public struct ArcRing: Equatable, Sendable {
        public var left: Double
        public var tone: AccountTone
    }

    public var service: String
    public var name: String
    /// How many accounts this tile stands for when an agent's accounts are grouped (`>= 3`).
    public var count: Int?
    /// Outer (short) and optional inner (long) rings, never empty.
    public var rings: [ArcRing]
    /// The window shown in the subtitle: percent left (0...100), its tone, and the box's reset string if given.
    public var percent: Int
    public var tone: AccountTone
    public var reset: String?

    /// Subtitle under the tile's name: `"94% · 16:47"` when the box gave a reset time, else `"94% left"`.
    public var subtitle: String {
        if let reset, !reset.isEmpty { return "\(percent)% · \(reset)" }
        return "\(percent)% left"
    }

    /// VoiceOver description for the tile.
    public var spoken: String {
        var parts = [name]
        if let count, count > 1 { parts.append("\(count) accounts") }
        parts.append("\(percent) percent left")
        if let reset, !reset.isEmpty { parts.append("resets \(reset)") }
        return parts.joined(separator: ", ")
    }
}

/// One quiet line below the busy computers: idle computers folded together, and unreachable or older
/// computers each named on their own line.
public enum QuietLine: Equatable, Sendable {
    /// One or more idle computers when something else works (or this Mac alone when it's your only computer).
    case idle([String])
    /// Every reached computer (two or more) is idle and nothing works anywhere.
    case everywhere
    /// Work left running in the background on this Mac with no active sessions listed.
    case background
    /// A computer currently being reached.
    case reaching(String)
    /// A computer running an older Kuvo that doesn't report its sessions.
    case older(String)
    /// A computer not heard from lately.
    case away(String)

    public var words: String {
        switch self {
        case .idle(let names): return "Nothing at work on " + Self.listed(names)
        case .everywhere: return "Nothing at work on your computers"
        case .background: return "Work is running in the background on this Mac"
        case .reaching(let name): return "Reaching \(name)…"
        case .older(let name): return "Update Kuvo on \(name) to see its work"
        case .away(let name): return "\(name) is away"
        }
    }

    private static func listed(_ names: [String]) -> String {
        names.count <= 1 ? names.joined() : names.dropLast().joined(separator: ", ") + " and " + names.last!
    }
}

/// What the menu bar item shows, from where Kuvo on this Mac is and what the box last said.
public struct MenuBarLook: Equatable, Sendable {
    /// An agent's accounts share one tile from this many, matching `railOf` (`GROUP_FROM` in `limit-card.ts`).
    public static let groupFrom = 3

    /// Where Kuvo on this Mac is, as the helper sees it.
    public enum Stage: Equatable, Sendable {
        /// Its server hasn't answered yet (as it starts, or starts again).
        case starting
        case running(AtWork)
        /// Stop was asked for: it goes in a moment, the item with it.
        case stopping
    }

    public var stage: Stage

    public init(_ stage: Stage) {
        self.stage = stage
    }

    var atWork: AtWork? {
        if case .running(let atWork) = stage { return atWork }
        return nil
    }

    /// Your computers, as the box says them, this one first; from an older box that doesn't list
    /// them, this one alone, from what it says of itself.
    public var computers: [AtWork.Computer] {
        guard let atWork else { return [] }
        if let computers = atWork.computers, !computers.isEmpty { return computers }
        return [AtWork.Computer(key: "", name: "This Mac", kind: "mac", here: true, reach: "connected", working: atWork.working, sessions: atWork.sessions,
                                waiting: atWork.waiting.sessions, asking: atWork.asking, rings: atWork.rings)]
    }

    /// Sessions at work on a computer, never fewer than the sessions it lists, so displayed counts
    /// and the badge always agree. Away or connecting computers never count as working.
    public static func workingCount(of computer: AtWork.Computer) -> Int {
        guard computer.isHere || computer.reach == "connected" else { return 0 }
        return max(computer.working ?? 0, computer.sessions.count)
    }

    /// Sessions waiting on you on a computer.
    public static func waitingCount(of computer: AtWork.Computer) -> Int {
        guard computer.isHere || computer.reach == "connected" else { return 0 }
        return max(computer.waiting ?? 0, computer.asking.count)
    }

    /// Whether a computer has work or sessions waiting on you and gets its own group in the panel.
    public static func isActive(_ computer: AtWork.Computer) -> Bool {
        workingCount(of: computer) > 0 || waitingCount(of: computer) > 0
    }

    /// Computers with work or sessions waiting on you, in the box's order.
    public var activeComputers: [AtWork.Computer] {
        computers.filter(Self.isActive)
    }

    /// Quiet lines for every computer without active work: idle computers folded into one line,
    /// plus background work on this Mac and any reaching, older, or away computers.
    public var quietLines: [QuietLine] {
        guard let atWork else { return [] }
        let all = computers
        let active = activeComputers
        let inactive = all.filter { !Self.isActive($0) }

        var hasBackground = false
        var idle: [String] = []
        var reaching: [String] = []
        var older: [String] = []
        var away: [String] = []

        for computer in inactive {
            if computer.isHere {
                if atWork.background > 0 {
                    hasBackground = true
                } else {
                    idle.append("this Mac")
                }
            } else if computer.reach == "connecting" {
                reaching.append(computer.name)
            } else if computer.reach == "connected" {
                if computer.working == nil {
                    older.append(computer.name)
                } else {
                    idle.append(computer.name)
                }
            } else {
                away.append(computer.name)
            }
        }

        var lines: [QuietLine] = []
        if hasBackground { lines.append(.background) }
        if !idle.isEmpty {
            if active.isEmpty && !hasBackground && idle.count >= 2 {
                lines.append(.everywhere)
            } else {
                lines.append(.idle(idle))
            }
        }
        lines.append(contentsOf: reaching.map { .reaching($0) })
        lines.append(contentsOf: older.map { .older($0) })
        lines.append(contentsOf: away.map { .away($0) })
        return lines
    }

    /// Accounts shown once at the top, following the app's `railOf` rule: signed in on this Mac,
    /// plan not ended, with numbers (never an empty ring); from three accounts of one agent, one
    /// tile showing the emptiest.
    public var usageTiles: [UsageTile] {
        guard let atWork else { return [] }
        let source: [AtWork.Account]
        if let computers = atWork.computers, !computers.isEmpty, let here = computers.first(where: \.isHere) {
            source = here.rings
        } else {
            source = atWork.rings
        }
        let eligible = source.filter { $0.ended != true && $0.hasNumbers }
        guard !eligible.isEmpty else { return [] }

        var groups: [String: [AtWork.Account]] = [:]
        for account in eligible {
            groups[account.service, default: []].append(account)
        }

        var tiles: [UsageTile] = []
        var placed = Set<String>()
        for account in eligible {
            let key = account.service
            let members = groups[key] ?? [account]
            if members.count < Self.groupFrom {
                tiles.append(Self.tile(for: account, name: account.title, count: account.count, grouped: false))
                continue
            }
            if placed.contains(key) { continue }
            placed.insert(key)
            // Worst tone first (danger > warning > calm), then emptiest remaining share.
            let emptiest = members.min { a, b in
                let ta = Self.worstTone(of: a).severity, tb = Self.worstTone(of: b).severity
                if ta != tb { return ta < tb }
                return Self.tightestLeft(of: a) < Self.tightestLeft(of: b)
            } ?? account
            let base = Self.baseTitle(of: account.title)
            tiles.append(Self.tile(for: emptiest, name: base, count: members.count, grouped: true))
        }
        return tiles
    }

    private static func baseTitle(of title: String) -> String {
        if let range = title.range(of: " · ") {
            let prefix = String(title[..<range.lowerBound]).trimmingCharacters(in: .whitespaces)
            if !prefix.isEmpty { return prefix }
        }
        return title
    }

    private static func tightestLeft(of account: AtWork.Account) -> Double {
        let values = [account.short, account.long].compactMap { $0?.left }
        return values.min() ?? 1
    }

    private static func ringTone(of ring: AtWork.Ring, accountTone: String?, isPrimary: Bool) -> AccountTone {
        AccountTone.from(tone: ring.tone ?? (isPrimary ? accountTone : nil), level: ring.level)
    }

    private static func worstTone(of account: AtWork.Account) -> AccountTone {
        var tones: [AccountTone] = []
        if let short = account.short { tones.append(ringTone(of: short, accountTone: account.tone, isPrimary: true)) }
        if let long = account.long { tones.append(ringTone(of: long, accountTone: account.tone, isPrimary: account.short == nil)) }
        return tones.min(by: { $0.severity < $1.severity }) ?? .unknown
    }

    private static func tile(for account: AtWork.Account, name: String, count: Int?, grouped: Bool) -> UsageTile {
        var arcs: [UsageTile.ArcRing] = []
        var shortArc: (ring: AtWork.Ring, tone: AccountTone)?
        var longArc: (ring: AtWork.Ring, tone: AccountTone)?
        if let short = account.short {
            let tone = ringTone(of: short, accountTone: account.tone, isPrimary: true)
            arcs.append(.init(left: short.left, tone: tone))
            shortArc = (short, tone)
        }
        if let long = account.long {
            let tone = ringTone(of: long, accountTone: account.tone, isPrimary: account.short == nil)
            arcs.append(.init(left: long.left, tone: tone))
            longArc = (long, tone)
        }
        // Shown window: the one needing attention (worse tone); for a grouped tile with equal tone,
        // the tighter window so the subtitle reflects why that account was chosen as emptiest;
        // otherwise the primary/short window.
        let shown: (ring: AtWork.Ring, tone: AccountTone)
        if let shortArc, let longArc {
            if longArc.tone.severity != shortArc.tone.severity {
                shown = longArc.tone.severity < shortArc.tone.severity ? longArc : shortArc
            } else if grouped, longArc.ring.left < shortArc.ring.left {
                shown = longArc
            } else {
                shown = shortArc
            }
        } else {
            shown = shortArc ?? longArc!
        }
        let reset = shown.ring.reset ?? account.reset
        return UsageTile(
            service: account.service,
            name: name,
            count: count,
            rings: arcs,
            percent: Int((shown.ring.left * 100).rounded()),
            tone: shown.tone,
            reset: reset
        )
    }

    /// How many sessions are at work on all your computers.
    var workingEverywhere: Int { computers.reduce(0) { $0 + Self.workingCount(of: $1) } }

    /// How many sessions wait on you on your other computers (this one's are in `waiting`).
    var waitingElsewhere: Int { computers.filter { !$0.isHere }.reduce(0) { $0 + Self.waitingCount(of: $1) } }

    /// The count beside the mark: sessions at work on all your computers, none while there are none.
    public var count: Int? {
        let working = workingEverywhere
        return working > 0 ? working : nil
    }

    /// Whether the mark has its dot: something waits on you, in any area this box counts, or a
    /// session on another of your computers.
    public var needsYou: Bool {
        guard let waiting = atWork?.waiting else { return false }
        return waiting.sessions + waiting.bots + waiting.queue + waitingElsewhere > 0
    }

    /// What VoiceOver says of the item.
    public var spoken: String {
        switch stage {
        case .starting: return "Kuvo, starting"
        case .stopping: return "Kuvo, stopping"
        case .running(let atWork):
            var said = ["Kuvo"]
            let working = workingEverywhere, waiting = atWork.waiting.sessions + waitingElsewhere
            if working > 0 { said.append(working == 1 ? "1 session at work" : "\(working) sessions at work") }
            if waiting > 0 { said.append("\(waiting) waiting on you") }
            if said.count == 1 { said.append("nothing at work") }
            return said.joined(separator: ", ")
        }
    }

    /// The panel's line beside its title.
    public var status: String {
        switch stage {
        case .starting: return "Starting…"
        case .stopping: return "Stopping…"
        case .running: return "Running"
        }
    }

    /// Whether Stop asks first: while the box says something would stop, or while that isn't known,
    /// or while the desktop app is open (`appOpen`: its window closes too).
    public func stopAsks(appOpen: Bool) -> Bool { appOpen || (atWork?.busy ?? true) }

    /// The question Stop asks first, in words.
    public func stopQuestion(appOpen: Bool) -> (title: String, detail: String) {
        let working = atWork?.working ?? 0
        var said: [String] = []
        switch working {
        case 0 where atWork == nil: said.append("Kuvo may be at work.")
        case 0 where atWork?.busy == true: said.append("Work is still running.")
        case 0: break
        case 1: said.append("A session is at work.")
        default: said.append("\(working) sessions are at work.")
        }
        said.append(appOpen ? "Kuvo stops now, and its window closes. It starts again when you open Kuvo." : "Kuvo stops now, and starts again when you open it.")
        return ("Stop Kuvo on this Mac?", said.joined(separator: " "))
    }

    /// Whether Stop can be asked for now.
    public var canStop: Bool { stage != .stopping }
}
#endif
