#if os(macOS)
import AppKit
import Foundation
import SwiftUI
import Testing
@testable import KuvoHelperKit

/// Kuvo in the menu bar: what the item and its panel show from what the box says
/// (`kuvo/box/at-work`, PROTOCOL.md "In the menu bar"), and the server it reads that from.
@MainActor
@Suite struct MenuBarTests {
    /// As the box answers (box/test/at-work.test.ts holds the box to the same shape).
    static let answer = """
    {"applies":true,"working":3,"sessions":[{"id":"ses_1","title":"Fix sign-up form validation","bot":"Mira"},{"id":"ses_2","title":"Nightly dependency bump"},{"id":"ses_3","title":"Write the release notes","bot":"Otto"}],
     "asking":[{"id":"ses_4","title":"Deploy preview to staging","asks":"asks to run a command"}],"waiting":{"sessions":1,"bots":0,"queue":0},"background":1,"busy":true,
     "rings":[{"service":"claude","title":"Claude","short":{"used":0.62,"level":"calm"},"long":{"used":0.34,"level":"calm"}},{"service":"codex","title":"Codex","short":{"used":0.81,"level":"near"}}],"newer":"left as it is"}
    """

    static var said: AtWork { AtWork.read(Data(answer.utf8))! }

    /// As a box with two other computers answers (box/bridge-tests/at-work-computers.test.js holds
    /// the box to it): this Mac, a machine at work with a session waiting on you, and a Mac away.
    static let everywhere = """
    {"applies":true,"working":1,"sessions":[{"id":"ses_1","title":"Fix sign-up form validation","bot":"Mira"}],"asking":[],"waiting":{"sessions":0,"bots":0,"queue":0},"background":0,"busy":true,
     "rings":[{"service":"claude","title":"Claude","short":{"used":0.62,"level":"calm"}},{"service":"codex","title":"Codex","short":{"used":0.91,"level":"near"},"long":{"used":0.4,"level":"calm"}}],
     "computers":[
      {"key":"","name":"MacBook Pro","kind":"mac","here":true,"reach":"connected","working":1,"sessions":[{"id":"ses_1","title":"Fix sign-up form validation","bot":"Mira"}],"waiting":0,"asking":[],
       "rings":[{"service":"claude","title":"Claude","short":{"used":0.62,"level":"calm"}}]},
      {"key":"KEYminiKEYminiKEYminiKEYminiKEYminiKEYmini0","name":"mini-local","kind":"mac","reach":"connected","working":2,"sessions":[{"id":"ses_a","title":"Ship the release"},{"id":"ses_b","title":"Nightly dependency bump"}],
       "waiting":1,"asking":[{"id":"ses_q","title":"Deploy preview to staging","asks":"asks to run a command"}],
       "rings":[{"service":"claude","title":"Claude","short":{"used":0.62,"level":"calm"}},{"service":"codex","title":"Codex","short":{"used":0.91,"level":"near"},"long":{"used":0.4,"level":"calm"}}]},
      {"key":"KEYdevboxKEYdevboxKEYdevboxKEYdevboxKEYdevb","name":"devbox","kind":"machine","reach":"away","sessions":[],"asking":[],"rings":[]}
     ]}
    """

    static let quiet = AtWork(applies: true, working: 0, sessions: [], asking: [], waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false, rings: [])

    @Test func theItemShowsHowManySessionsWorkAndWhetherSomethingWaitsOnYou() {
        let look = MenuBarLook(.running(Self.said))
        #expect(look.count == 3)
        #expect(look.needsYou)
        #expect(look.spoken == "Kuvo, 3 sessions at work, 1 waiting on you")
        let idle = MenuBarLook(.running(Self.quiet))
        #expect(idle.count == nil, "no count while nothing works")
        #expect(!idle.needsYou)
        #expect(idle.spoken == "Kuvo, nothing at work")
        // Before the box answers, nothing is claimed.
        #expect(MenuBarLook(.starting).count == nil)
        #expect(MenuBarLook(.starting).spoken == "Kuvo, starting")
    }

    /// Every one of your computers (#781): the item counts what's at work on all of them, and its
    /// dot is for a session waiting on any of them; the panel lists each, this Mac first.
    @Test func theItemAndPanelShowEveryComputer() throws {
        let said = try #require(AtWork.read(Data(Self.everywhere.utf8)))
        let look = MenuBarLook(.running(said))
        #expect(look.computers.map(\.name) == ["MacBook Pro", "mini-local", "devbox"])
        #expect(look.computers.map(\.isHere) == [true, false, false])
        #expect(look.count == 3, "one here, two on mini-local")
        #expect(look.needsYou, "a session on mini-local waits on you")
        #expect(look.spoken == "Kuvo, 3 sessions at work, 1 waiting on you")
        // Each computer's own rings: mini-local's Codex isn't this Mac's.
        #expect(look.computers[0].rings.map(\.service) == ["claude"])
        #expect(look.computers[1].rings.map(\.service) == ["claude", "codex"])
        // Away: nothing said of it now.
        #expect(look.computers[2].reach == "away" && look.computers[2].working == nil)
        // Stop is this Mac's alone: it asks of this Mac's one session, not the others'.
        #expect(look.stopQuestion(appOpen: false).detail == "A session is at work. Kuvo stops now, and starts again when you open it.")
        // An older box that lists no computers: this Mac alone, from what it says of itself.
        let older = MenuBarLook(.running(Self.said))
        #expect(older.computers.count == 1)
        #expect(older.computers[0].isHere && older.computers[0].working == 3 && older.computers[0].asking.count == 1)
    }

    /// Usage is shown once at the top per account on this Mac, never repeated under every computer;
    /// follows `railOf`: accounts on this Mac whose plan hasn't ended, grouped from three of an agent
    /// showing the emptiest; colours follow card tone; reset uses the box's string without inventing one.
    @Test func accountsAreShownOnceAndFollowTheRailRule() throws {
        let claudeHere = AtWork.Account(
            service: "claude", title: "Claude",
            short: .init(used: 0.06, level: "calm", tone: "calm", reset: "16:47"),
            long: .init(used: 0.38, level: "calm")
        )
        let codexHere = AtWork.Account(
            service: "codex", title: "Codex",
            // 29% left, level "near" on an older check, but box card tone is calm: tone wins.
            short: .init(used: 0.71, level: "near", tone: "calm", reset: "15:23"),
            long: .init(used: 0.19, level: "calm")
        )
        let remoteOnly = AtWork.Account(
            service: "cursor", title: "Grok Build · atlas",
            short: .init(used: 0.5, level: "calm")
        )
        let endedPlan = AtWork.Account(
            service: "grok", title: "Grok",
            short: .init(used: 0.1, level: "calm"),
            ended: true
        )
        let shared = AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false,
            rings: [claudeHere, codexHere, remoteOnly, endedPlan],
            computers: [
                .init(key: "k1", name: "MacBook Pro", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: [claudeHere, codexHere, endedPlan]),
                .init(key: "k2", name: "mac-mini", kind: "mac", reach: "connected", working: 1, sessions: [.init(id: "s1", title: "Ship release")], waiting: 0, asking: [], rings: [claudeHere, codexHere]),
                .init(key: "k3", name: "atlas", kind: "machine", reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: [claudeHere, remoteOnly]),
            ]
        )
        let plan = MenuBarPanel.plan(for: MenuBarLook(.running(shared)))
        #expect(plan.accounts.map(\.name) == ["Claude", "Codex"], "shown once for this Mac; remote-only and ended dropped")
        #expect(plan.accounts[0].subtitle == "94% · 16:47")
        #expect(plan.accounts[0].tone == .calm)
        #expect(plan.accounts[0].rings.count == 2)
        #expect(plan.accounts[1].subtitle == "29% · 15:23")
        #expect(plan.accounts[1].tone == .calm, "follows box card tone rather than level")

        // Today's box omits reset: helper never invents one, shows "% left".
        let todayPlan = MenuBarPanel.plan(for: MenuBarLook(.running(Self.said)))
        #expect(todayPlan.accounts.map(\.subtitle) == ["38% left", "19% left"])
        #expect(todayPlan.accounts.map(\.tone) == [.calm, .warning])

        // Three accounts of one agent collapse into one tile showing the emptiest; two stay separate.
        let threeClaude = AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false,
            rings: [],
            computers: [
                .init(key: "k1", name: "MacBook Pro", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: [
                    .init(service: "claude", title: "Claude · Work", short: .init(used: 0.20, level: "calm", tone: "calm", reset: "18:00")),
                    .init(service: "claude", title: "Claude · Max", short: .init(used: 1.0, level: "over", tone: "danger", reset: "16:47")),
                    .init(service: "claude", title: "Claude · Personal", short: .init(used: 0.50, level: "calm", tone: "calm", reset: "19:00")),
                    .init(service: "codex", title: "Codex · One", short: .init(used: 0.30, level: "calm", tone: "calm", reset: "15:00")),
                    .init(service: "codex", title: "Codex · Two", short: .init(used: 0.88, level: "near", tone: "warning", reset: "Fri 09:00")),
                ]),
            ]
        )
        let grouped = MenuBarPanel.plan(for: MenuBarLook(.running(threeClaude)))
        #expect(grouped.accounts.map(\.name) == ["Claude", "Codex · One", "Codex · Two"])
        #expect(grouped.accounts[0].count == 3)
        #expect(grouped.accounts[0].percent == 0, "emptiest of the three Claude accounts")
        #expect(grouped.accounts[0].tone == .danger)
        #expect(grouped.accounts[0].subtitle == "0% · 16:47")
        #expect(grouped.accounts[1].count == nil)
        #expect(grouped.accounts[2].tone == .warning)

        // Grouped 3+ accounts: worse tone (warning) beats a calm account with a lower long window.
        let mixedTones = AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false, rings: [],
            computers: [
                .init(key: "k1", name: "MacBook Pro", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: [
                    .init(service: "claude", title: "Claude · A", short: .init(used: 0.15, level: "calm", tone: "calm"), long: .init(used: 0.85, level: "calm", tone: "calm")),
                    .init(service: "claude", title: "Claude · B", short: .init(used: 0.80, level: "near", tone: "warning", reset: "14:30"), long: .init(used: 0.10, level: "calm", tone: "calm")),
                    .init(service: "claude", title: "Claude · C", short: .init(used: 0.50, level: "calm", tone: "calm")),
                ]),
            ]
        )
        let mixedTile = try #require(MenuBarPanel.plan(for: MenuBarLook(.running(mixedTones))).accounts.first)
        #expect(mixedTile.name == "Claude")
        #expect(mixedTile.count == 3)
        #expect(mixedTile.tone == .warning)
        #expect(mixedTile.percent == 20)
        #expect(mixedTile.subtitle == "20% · 14:30")

        // Grouped 3+ calm accounts: when an account's long window makes it emptiest, show that window.
        let calmLongTightest = AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false, rings: [],
            computers: [
                .init(key: "k1", name: "MacBook Pro", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: [
                    .init(service: "claude", title: "Claude · A", short: .init(used: 0.15, level: "calm", tone: "calm", reset: "16:00"), long: .init(used: 0.85, level: "calm", tone: "calm", reset: "Fri 09:00")),
                    .init(service: "claude", title: "Claude · B", short: .init(used: 0.60, level: "calm", tone: "calm")),
                    .init(service: "claude", title: "Claude · C", short: .init(used: 0.40, level: "calm", tone: "calm")),
                ]),
            ]
        )
        let calmTile = try #require(MenuBarPanel.plan(for: MenuBarLook(.running(calmLongTightest))).accounts.first)
        #expect(calmTile.percent == 15)
        #expect(calmTile.subtitle == "15% · Fri 09:00")
    }

    /// Never show a ring with no numbers: neither a stray remote row ("Claude · hetzner") nor a
    /// local account that hasn't reported any window yet.
    @Test func noEmptyRingIsEverShown() {
        let withEmpty = AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false,
            rings: [
                .init(service: "claude", title: "Claude · hetzner"),
                .init(service: "codex", title: "Codex", short: nil, long: nil),
            ],
            computers: [
                .init(key: "k1", name: "MacBook Pro", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: [
                    .init(service: "claude", title: "Claude", short: .init(used: 0.1, level: "calm")),
                    .init(service: "codex", title: "Codex"),
                ]),
                .init(key: "k2", name: "hetzner", kind: "machine", reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: [
                    .init(service: "claude", title: "Claude · hetzner"),
                ]),
                .init(key: "k3", name: "mini-local", kind: "mac", reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: []),
            ]
        )
        let plan = MenuBarPanel.plan(for: MenuBarLook(.running(withEmpty)))
        #expect(plan.accounts.map(\.name) == ["Claude"])
        #expect(plan.accounts.allSatisfy { !$0.rings.isEmpty })

        // Even on an older box with no `computers` array, empty rings are still dropped.
        let olderEmpty = AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false,
            rings: [.init(service: "claude", title: "Claude · hetzner")]
        )
        #expect(MenuBarPanel.plan(for: MenuBarLook(.running(olderEmpty))).accounts.isEmpty)
    }

    /// Only computers with work get their own group; idle computers fold into one quiet line, and
    /// reaching, older-Kuvo, and away computers each get one quiet line of their own.
    @Test func idleComputersFoldIntoOneQuietLine() {
        let busy = MenuBarPanel.plan(for: Self.standInBusy())
        #expect(busy.groups.map(\.computer.name) == ["Studio MacBook Pro 16-inch (2025)", "mac-mini"])
        #expect(busy.quiet == [.idle(["atlas", "orbit"]), .away("lab-server")])
        #expect(busy.quiet.map(\.words) == ["Nothing at work on atlas and orbit", "lab-server is away"])

        // When nothing works anywhere across multiple computers: one folded line, never repeated.
        let calm = MenuBarPanel.plan(for: Self.standInNothingAtWork())
        #expect(calm.groups.isEmpty)
        #expect(calm.quiet == [.everywhere, .away("lab-server")])
        #expect(calm.quiet.map(\.words) == ["Nothing at work on your computers", "lab-server is away"])

        // Single computer (this Mac alone) idle.
        let alone = MenuBarPanel.plan(for: MenuBarLook(.running(Self.quiet)))
        #expect(alone.groups.isEmpty)
        #expect(alone.quiet == [.idle(["this Mac"])])
        #expect(alone.quiet.map(\.words) == ["Nothing at work on this Mac"])

        // Idle this Mac alongside reaching and older-Kuvo peers while another computer works.
        let mixed = AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false,
            rings: [],
            computers: [
                .init(key: "k1", name: "MacBook Pro", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: []),
                .init(key: "k2", name: "mac-mini", kind: "mac", reach: "connected", working: 2, sessions: [.init(id: "s1", title: "One"), .init(id: "s2", title: "Two")], waiting: 0, asking: [], rings: []),
                .init(key: "k3", name: "atlas", kind: "machine", reach: "connecting", working: nil, sessions: [], waiting: nil, asking: [], rings: []),
                .init(key: "k4", name: "orbit", kind: "machine", reach: "connected", working: nil, sessions: [], waiting: nil, asking: [], rings: []),
            ]
        )
        let mixedPlan = MenuBarPanel.plan(for: MenuBarLook(.running(mixed)))
        #expect(mixedPlan.groups.map(\.computer.name) == ["mac-mini"])
        #expect(mixedPlan.quiet == [.idle(["this Mac"]), .reaching("atlas"), .older("orbit")])
        #expect(mixedPlan.quiet.map(\.words) == [
            "Nothing at work on this Mac",
            "Reaching atlas…",
            "Update Kuvo on orbit to see its work",
        ])
    }

    /// Every count you can see in the panel adds up to the menu bar badge, with nothing clipped.
    @Test func theBadgeEqualsWhatIsListedAcrossEverySetup() {
        func verify(_ look: MenuBarLook, expectedBadge: Int?, _ label: String) {
            let plan = MenuBarPanel.plan(for: look)
            #expect(look.count == expectedBadge, "\(label): badge")
            #expect(plan.totalWorking == (expectedBadge ?? 0), "\(label): group headers sum to badge")
            for group in plan.groups where !group.shownWorking.isEmpty {
                #expect(group.shownWorking.count + group.moreWorking == group.workingCount, "\(label): \(group.computer.name) shown + more == workingCount")
            }
        }

        // One busy computer (8 at work: 5 shown + 3 more on mac-mini = 8).
        let busyLook = Self.standInBusy()
        verify(busyLook, expectedBadge: 8, "one busy computer")
        let busyMini = MenuBarPanel.plan(for: busyLook).groups.last!
        #expect(busyMini.shownWorking.count == 5)
        #expect(busyMini.moreWorking == 3)

        // Two busy computers (8 + 4 = 12: 2+6 and 2+2).
        let twoLook = Self.standInTwoComputers()
        verify(twoLook, expectedBadge: 12, "two busy computers")
        let twoGroups = MenuBarPanel.plan(for: twoLook).groups.filter { $0.workingCount > 0 }
        #expect(twoGroups.map { [$0.shownWorking.count, $0.moreWorking] } == [[2, 6], [2, 2]])

        // Nothing at work.
        verify(Self.standInNothingAtWork(), expectedBadge: nil, "nothing at work")

        // Six busy computers: 1 row + more each, still adds up to badge.
        let sessions = (1...5).map { AtWork.Session(id: "s\($0)", title: "Task \($0)") }
        let sixBusy = AtWork(
            applies: true, working: 5, sessions: sessions, asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: true, rings: [],
            computers: (1...6).map { n in
                .init(key: "k\(n)", name: "node-\(n)", kind: "machine", here: n == 1 ? true : nil, reach: "connected", working: 5, sessions: sessions, waiting: 0, asking: [], rings: [])
            }
        )
        verify(MenuBarLook(.running(sixBusy)), expectedBadge: 30, "six busy computers")
        #expect(MenuBarPanel.plan(for: MenuBarLook(.running(sixBusy))).groups.allSatisfy { $0.shownWorking.count == 1 && $0.moreWorking == 4 })

        // Eight busy computers: heads-only fallback (0 rows), every header still sums to badge.
        let eightBusy = AtWork(
            applies: true, working: 3, sessions: Array(sessions.prefix(3)), asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: true, rings: [],
            computers: (1...8).map { n in
                .init(key: "k\(n)", name: "node-\(n)", kind: "machine", here: n == 1 ? true : nil, reach: "connected", working: 3, sessions: Array(sessions.prefix(3)), waiting: 0, asking: [], rings: [])
            }
        )
        verify(MenuBarLook(.running(eightBusy)), expectedBadge: 24, "eight busy computers")
        #expect(MenuBarPanel.plan(for: MenuBarLook(.running(eightBusy))).groups.allSatisfy { $0.shownWorking.isEmpty && $0.moreWorking == 0 && $0.workingCount == 3 })

        // Defensive: if a payload ever lists more sessions than `working`, both badge and panel agree.
        let mismatched = AtWork(
            applies: true, working: 1, sessions: Array(sessions.prefix(3)), asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: true, rings: []
        )
        verify(MenuBarLook(.running(mismatched)), expectedBadge: 3, "mismatched working < sessions")
    }

    /// Computer names and session titles cut at the end (never mid-word); session rows carry
    /// project · bot and expose their full title in tooltips.
    @Test func namesCutAtTheEndAndSessionsCarryPlaceAndTooltip() {
        #expect(MenuBarPanel.nameTruncation == .tail, "never truncate mid-word")

        let both = AtWork.Session(id: "s1", title: "Rate limits per API key, with a header that says what's left", project: "API", bot: "Mira")
        #expect(both.place == "API · Mira")
        #expect(MenuBarPanel.tooltip(for: both) == "Rate limits per API key, with a header that says what's left\nAPI · Mira")

        let projectOnly = AtWork.Session(id: "s2", title: "Fix the sign-up form wiping on a taken email", project: "Website")
        #expect(projectOnly.place == "Website")
        #expect(MenuBarPanel.tooltip(for: projectOnly) == "Fix the sign-up form wiping on a taken email\nWebsite")

        let titleOnly = AtWork.Session(id: "s3", title: "Flaky webhook retry test")
        #expect(titleOnly.place.isEmpty)
        #expect(MenuBarPanel.tooltip(for: titleOnly) == "Flaky webhook retry test")

        let asking = AtWork.Asking(id: "a1", title: "Move the blog to the new static site", project: "Website", asks: "has a question for you")
        #expect(MenuBarPanel.tooltip(for: asking) == "Move the blog to the new static site\nWebsite · has a question for you")

        // Empty or whitespace-only titles and asks fall back cleanly.
        let blankSession = AtWork.Session(id: "s4", title: "   ")
        #expect(MenuBarPanel.tooltip(for: blankSession) == "A session")
        let blankAsking = AtWork.Asking(id: "a2", title: "", asks: "   ")
        #expect(MenuBarPanel.tooltip(for: blankAsking) == "A session")
    }

    /// A click opens the desktop app at the computer, or the session: by a link it takes, this
    /// Mac's by no key (the app's own box), another's by its key.
    @Test func openingAComputerOrASessionIsALinkTheAppTakes() {
        #expect(OpenAt(computer: nil).url.absoluteString == "kuvo-code://open")
        #expect(OpenAt(computer: nil, session: "ses_1").url.absoluteString == "kuvo-code://open?session=ses_1")
        #expect(OpenAt(computer: "KEY-_mini0", session: "ses_q").url.absoluteString == "kuvo-code://open?computer=KEY-_mini0&session=ses_q")
    }

    /// Open Kuvo opens the very copy of the desktop app that told this Mac's Kuvo where it is; where
    /// that's gone (or isn't Kuvo), the newest copy installed, never an older one with the same ID.
    @Test func openKuvoOpensTheAppThatRegisteredElseTheNewestCopy() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: "kuvo-desktop-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: folder) }
        func app(_ name: String, id: String = "run.kuvo.code", version: String, build: String) throws -> URL {
            let url = folder.appending(path: "\(name)/Kuvo.app")
            try FileManager.default.createDirectory(at: url.appending(path: "Contents/MacOS"), withIntermediateDirectories: true)
            let info: [String: Any] = ["CFBundleIdentifier": id, "CFBundleShortVersionString": version, "CFBundleVersion": build, "CFBundleExecutable": "kuvo", "CFBundlePackageType": "APPL"]
            try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0).write(to: url.appending(path: "Contents/Info.plist"))
            return url
        }
        let old = try app("old", version: "0.9.180", build: "0.9.180")
        let beta = try app("beta", version: "1.0.0-beta.2", build: "1.0.0b2")
        let release = try app("release", version: "1.0.0", build: "1.0.0")
        let other = try app("other", id: "com.example.other", version: "9.9.9", build: "9.9.9")
        let all = [old, release, beta, other]
        // The registered copy, though a newer one is installed.
        #expect(DesktopApp.pick(registered: beta, copies: all, app: "run.kuvo.code", trusted: { _ in true }) == beta)
        // None registered, or it's gone, another app, or not Kuvo's: the newest copy (a release above its betas).
        #expect(DesktopApp.pick(registered: nil, copies: [old, beta, release], app: "run.kuvo.code", trusted: { _ in true }) == release)
        #expect(DesktopApp.pick(registered: folder.appending(path: "gone/Kuvo.app"), copies: [old, beta], app: "run.kuvo.code", trusted: { _ in true }) == beta)
        #expect(DesktopApp.pick(registered: other, copies: [old, beta], app: "run.kuvo.code", trusted: { _ in true }) == beta)
        #expect(DesktopApp.pick(registered: old, copies: [old, beta], app: "run.kuvo.code", trusted: { $0 != old }) == beta)
        // Nothing of Kuvo's installed.
        #expect(DesktopApp.pick(registered: nil, copies: [other], app: "run.kuvo.code", trusted: { _ in true }) == nil)
    }

    @Test func stopAsksFirstWhileTheBoxSaysSomethingWouldStopOrDoesntSayYetOrTheAppIsOpen() {
        #expect(MenuBarLook(.running(Self.said)).stopAsks(appOpen: false))
        #expect(MenuBarLook(.running(Self.said)).stopQuestion(appOpen: false).detail == "3 sessions are at work. Kuvo stops now, and starts again when you open it.")
        #expect(!MenuBarLook(.running(Self.quiet)).stopAsks(appOpen: false), "nothing at work: it just stops")
        var background = Self.quiet
        background.busy = true
        #expect(MenuBarLook(.running(background)).stopAsks(appOpen: false), "the box's word, not a count of this item's")
        #expect(MenuBarLook(.starting).stopAsks(appOpen: false), "not known yet: asked")
        // The desktop app open: its window closes too, so it's asked, and said.
        #expect(MenuBarLook(.running(Self.quiet)).stopAsks(appOpen: true))
        #expect(MenuBarLook(.running(Self.quiet)).stopQuestion(appOpen: true).detail == "Kuvo stops now, and its window closes. It starts again when you open Kuvo.")
        #expect(!MenuBarLook(.stopping).canStop)
    }

    @Test func theDotIsForAnythingWaitingOnYouInAnyArea() {
        for waiting in [AtWork.Waiting(sessions: 0, bots: 1, queue: 0), AtWork.Waiting(sessions: 0, bots: 0, queue: 2)] {
            var said = Self.quiet
            said.waiting = waiting
            #expect(MenuBarLook(.running(said)).needsYou)
        }
    }

    @Test func anAnswerThisCantReadIsLeftOut() {
        #expect(AtWork.read(Data(#"{"applies":true}"#.utf8)) == nil)
        #expect(AtWork.read(Data("not json".utf8)) == nil)
        #expect(Self.said.rings[1].long == nil, "an account with one ring has one")
    }

    /// Only the server the helper started is read from: a record naming another password (one a
    /// crash left, its port maybe someone else's) isn't.
    @Test func onlyTheServerTheHelperStartedIsReached() throws {
        let run = FileManager.default.temporaryDirectory.appending(path: "kuvo-menu-bar-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: run, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: run) }
        try Data(#"{"pid":123,"port":40123,"password":"ours"}"#.utf8).write(to: run.appending(path: "serve.json"))
        let server = try #require(BoxServer.recorded(in: run, password: "ours"))
        #expect(server.port == 40123)
        let request = server.request("kuvo/box/at-work/events")
        #expect(request.url?.absoluteString == "http://127.0.0.1:40123/kuvo/box/at-work/events")
        #expect(request.value(forHTTPHeaderField: "Authorization") == "Basic " + Data("opencode:ours".utf8).base64EncodedString())
        #expect(BoxServer.recorded(in: run, password: "another") == nil)
        #expect(BoxServer.recorded(in: run, password: nil) == nil, "before it started one")
    }

    /// The mark is the committed asset, drawn as a template at the menu bar's size, so macOS tints
    /// it for a light or dark menu bar and when it's selected, as its own icons.
    @Test func theMarkIsTheAssetAsATemplate() throws {
        let file = URL(filePath: #filePath).deletingLastPathComponent().appending(path: "../../Assets/kuvo-mark.png").standardizedFileURL
        #expect(try Data(contentsOf: file) == MenuBarMark.png, "mac/helper/Assets/kuvo-mark.png and the bytes the program carries")
        let image = MenuBarMark.image()
        #expect(image.isTemplate)
        #expect(image.size == NSSize(width: 18, height: 18))
        #expect(image.representations.first?.pixelsWide == 54)
    }

    /// Each service the box reads limits of has its mark, the desktop app's own file, as a template;
    /// one Kuvo has no mark for (or an id that isn't one) has none, and keeps its letter.
    @Test @MainActor func theRingsShowEachServicesMark() {
        for service in ["claude", "codex", "grok", "cursor", "antigravity", "copilot", "openrouter", "zai", "ollama", "opencode"] {
            let mark = ServiceMark.image(service)
            #expect(mark != nil, "\(service)")
            #expect(mark?.isTemplate == true)
        }
        #expect(ServiceMark.image("newservice") == nil)
        #expect(ServiceMark.image("../marks/claude") == nil)
    }

    /// The desktop app says which file each service is drawn with (`MARKS`): the panel draws the same.
    @Test @MainActor func theRingsUseTheDesktopAppsMarks() throws {
        let gpui = URL(filePath: #filePath).deletingLastPathComponent().appending(path: "../../../../gpui").standardizedFileURL
        let source = try String(contentsOf: gpui.appending(path: "kuvo_ui/src/icon.rs"), encoding: .utf8)
        let marks = source.matches(of: /\("([a-z0-9-]+)", "(marks\/[a-z0-9-]+\.svg)", include_bytes!/)
        #expect(marks.count >= 10, "the desktop app's list is found")
        for mark in marks {
            let drawn = NSImage(contentsOf: gpui.appending(path: "assets/\(mark.2)"))
            #expect(drawn != nil && ServiceMark.image(String(mark.1))?.tiffRepresentation == drawn?.tiffRepresentation, "\(mark.1) is drawn with \(mark.2)")
        }
    }

    // MARK: Stand-in scenes (made-up names, never real data)

    static let standInAccounts: [AtWork.Account] = [
        .init(service: "claude", title: "Claude",
              short: .init(used: 0.06, level: "calm", tone: "calm", reset: "16:47"),
              long: .init(used: 0.38, level: "calm", tone: "calm")),
        .init(service: "codex", title: "Codex",
              short: .init(used: 0.71, level: "calm", tone: "calm", reset: "15:23"),
              long: .init(used: 0.19, level: "calm", tone: "calm")),
    ]

    static let standInMiniSessions: [AtWork.Session] = [
        .init(id: "m1", title: "Fix the sign-up form wiping on a taken email", project: "Website"),
        .init(id: "m2", title: "Rate limits per API key, with a header that says what's left", project: "API", bot: "Mira"),
        .init(id: "m3", title: "Port the webhook retries to the job queue", project: "API", bot: "Mira"),
        .init(id: "m4", title: "Flaky webhook retry test", project: "API"),
        .init(id: "m5", title: "Dark mode for the settings page", project: "Website", bot: "Juno"),
        .init(id: "m6", title: "Export audit logs as CSV", project: "API"),
        .init(id: "m7", title: "Archive stale preview deploys", project: "Infra"),
        .init(id: "m8", title: "Document webhook signing", project: "Docs"),
    ]

    static func standInBusy() -> MenuBarLook {
        let asking = AtWork.Asking(id: "a1", title: "Move the blog to the new static site", project: "Website", asks: "has a question for you")
        return MenuBarLook(.running(AtWork(
            applies: true, working: 0, sessions: [], asking: [asking],
            waiting: .init(sessions: 1, bots: 0, queue: 0), background: 0, busy: false,
            rings: standInAccounts,
            computers: [
                .init(key: "here", name: "Studio MacBook Pro 16-inch (2025)", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 1, asking: [asking], rings: standInAccounts),
                .init(key: "mini", name: "mac-mini", kind: "mac", reach: "connected", working: 8, sessions: standInMiniSessions, waiting: 0, asking: [], rings: []),
                .init(key: "atlas", name: "atlas", kind: "machine", reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: []),
                .init(key: "orbit", name: "orbit", kind: "machine", reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: []),
                .init(key: "lab", name: "lab-server", kind: "machine", reach: "away", working: nil, sessions: [], waiting: nil, asking: [], rings: []),
            ]
        )))
    }

    static func standInTwoComputers() -> MenuBarLook {
        let asking = AtWork.Asking(id: "a1", title: "Move the blog to the new static site", project: "Website", asks: "has a question for you")
        let atlasSessions: [AtWork.Session] = [
            .init(id: "t1", title: "Nightly import of the order exports", project: "Data", bot: "Ledgerbot"),
            .init(id: "t2", title: "Bump the image base to the new LTS", project: "Infra"),
            .init(id: "t3", title: "Backfill missing invoice totals", project: "Data"),
            .init(id: "t4", title: "Rotate staging database credentials", project: "Infra"),
        ]
        return MenuBarLook(.running(AtWork(
            applies: true, working: 0, sessions: [], asking: [asking],
            waiting: .init(sessions: 1, bots: 0, queue: 0), background: 0, busy: false,
            rings: standInAccounts,
            computers: [
                .init(key: "here", name: "Studio MacBook Pro 16-inch (2025)", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 1, asking: [asking], rings: standInAccounts),
                .init(key: "mini", name: "mac-mini", kind: "mac", reach: "connected", working: 8, sessions: standInMiniSessions, waiting: 0, asking: [], rings: []),
                .init(key: "atlas", name: "atlas", kind: "machine", reach: "connected", working: 4, sessions: atlasSessions, waiting: 0, asking: [], rings: []),
                .init(key: "orbit", name: "orbit", kind: "machine", reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: []),
                .init(key: "lab", name: "lab-server", kind: "machine", reach: "away", working: nil, sessions: [], waiting: nil, asking: [], rings: []),
            ]
        )))
    }

    static func standInNothingAtWork() -> MenuBarLook {
        let calmAccounts: [AtWork.Account] = [
            .init(service: "claude", title: "Claude",
                  short: .init(used: 0.06, level: "calm", tone: "calm", reset: "16:47"),
                  long: .init(used: 0.38, level: "calm", tone: "calm")),
            .init(service: "codex", title: "Codex",
                  short: .init(used: 0.29, level: "calm", tone: "calm", reset: "Wed 12:53"),
                  long: .init(used: 0.14, level: "calm", tone: "calm")),
        ]
        return MenuBarLook(.running(AtWork(
            applies: true, working: 0, sessions: [], asking: [],
            waiting: .init(sessions: 0, bots: 0, queue: 0), background: 0, busy: false,
            rings: calmAccounts,
            computers: [
                .init(key: "here", name: "Studio MacBook Pro 16-inch (2025)", kind: "mac", here: true, reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: calmAccounts),
                .init(key: "mini", name: "mac-mini", kind: "mac", reach: "connected", working: 0, sessions: [], waiting: 0, asking: [], rings: []),
                .init(key: "lab", name: "lab-server", kind: "machine", reach: "away", working: nil, sessions: [], waiting: nil, asking: [], rings: []),
            ]
        )))
    }

    /// The real panel drawn in every state, light and dark, at its 340 pt width. When `HELPER_SHOTS`
    /// names a folder, saves the four required states framed under the menu bar, as the drafts were.
    @Test func thePanelDrawsInEveryState() throws {
        let states: [(String, MenuBarLook)] = [
            ("busy", Self.standInBusy()),
            ("two-computers", Self.standInTwoComputers()),
            ("nothing-at-work", Self.standInNothingAtWork()),
            ("starting", MenuBarLook(.starting)),
        ]
        let extra: [(String, MenuBarLook)] = [
            ("stopping", MenuBarLook(.stopping)),
            ("todays-box", MenuBarLook(.running(Self.said))),
            ("everywhere", MenuBarLook(.running(try #require(AtWork.read(Data(Self.everywhere.utf8)))))),
        ]
        let folder = ProcessInfo.processInfo.environment["HELPER_SHOTS"].map { URL(filePath: $0) }
        if let folder {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        }
        for (name, look) in states + extra {
            for dark in [false, true] {
                let panel = MenuBarPanel(look: look, actions: MenuBarActions(open: { _ in }, stop: {}), staticSpinner: true)
                    .environment(\.colorScheme, dark ? .dark : .light)
                let renderer = ImageRenderer(content: panel)
                renderer.scale = 2
                let image = try #require(renderer.nsImage)
                #expect(image.size.width == MenuBarPanel.width, "\(name): the panel keeps its 340 pt width")
                #expect(image.size.height > 80 && image.size.height < 700, "\(name): sensible height \(image.size.height)")
            }
        }
        guard let folder else { return }
        for (name, look) in states {
            for dark in [false, true] {
                let shot = PopoverShotFrame(look: look, dark: dark)
                let renderer = ImageRenderer(content: shot)
                renderer.scale = 2
                let cg = try #require(renderer.cgImage)
                let rep = NSBitmapImageRep(cgImage: cg)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                try png.write(to: folder.appending(path: "\(name)-\(dark ? "dark" : "light").png"))
            }
        }
    }
}

/// Frames the real `MenuBarPanel` under a menu bar strip on Kuvo's backdrop, matching the drafts.
private struct PopoverShotFrame: View {
    let look: MenuBarLook
    let dark: Bool

    private func hex(_ value: UInt32, _ alpha: Double = 1) -> Color {
        Color(.sRGB, red: Double((value >> 16) & 255) / 255, green: Double((value >> 8) & 255) / 255, blue: Double(value & 255) / 255, opacity: alpha)
    }

    var body: some View {
        let backdrop = dark ? hex(0x0F0F11) : hex(0xF5F4F2)
        let bar = dark ? hex(0x1A1A1D) : hex(0xE9E7E4)
        let border = dark ? hex(0x2B2B30) : hex(0xEBE9E7)
        let text = dark ? hex(0xEDEDF0) : hex(0x1F1D1B)
        let selected = dark ? hex(0xFFFFFF, 0x14 / 255) : hex(0x1F1A16, 0x0F / 255)

        VStack(alignment: .trailing, spacing: 0) {
            HStack(spacing: 0) {
                Spacer()
                HStack(spacing: 3) {
                    Image(nsImage: MenuBarMark.image()).renderingMode(.template).foregroundStyle(text)
                    if let count = look.count {
                        Text("\(count)").font(.system(size: 12, weight: .medium).monospacedDigit()).foregroundStyle(text)
                    }
                    if look.needsYou {
                        Circle().fill(Color.orange).frame(width: 5, height: 5).offset(y: -4)
                    }
                }
                .padding(.horizontal, 8).frame(height: 22)
                .background(RoundedRectangle(cornerRadius: 5).fill(selected))
                .padding(.trailing, 150)
            }
            .frame(height: 26)
            .background(bar)

            HStack {
                Spacer()
                MenuBarPanel(look: look, actions: MenuBarActions(open: { _ in }, stop: {}), staticSpinner: true)
                    .clipShape(RoundedRectangle(cornerRadius: 16))
                    .overlay(RoundedRectangle(cornerRadius: 16).strokeBorder(border, lineWidth: 1))
                    .shadow(color: .black.opacity(dark ? 0.45 : 0.12), radius: 18, y: 8)
                    .padding(.top, 6)
                    .padding(.trailing, 40)
            }
            .padding(.bottom, 40)
        }
        .frame(width: 440)
        .background(backdrop)
        .environment(\.colorScheme, dark ? .dark : .light)
    }
}
#endif
