#if os(macOS)
import AppKit
import SwiftUI

/// A service's mark in the panel's rings, by the box's `service` id: the desktop app's own files
/// (gpui/assets/marks), which scripts/build-helper.sh puts in the helper's Resources/Marks, drawn
/// as a template so they follow light and dark. None for an id Kuvo has no mark for.
public enum ServiceMark {
    /// Where the marks are: the helper's bundle; a test build, the desktop app's folder in the source.
    nonisolated(unsafe) public static var folder: URL? = {
        if let inBundle = Bundle.main.resourceURL?.appending(path: "Marks"), FileManager.default.fileExists(atPath: inBundle.path) { return inBundle }
        #if DEBUG
        return URL(filePath: #filePath).deletingLastPathComponent().appending(path: "../../../../gpui/assets/marks").standardizedFileURL
        #else
        return nil
        #endif
    }()

    /// The services drawn with another's mark, as the desktop app has them (`MARKS`, gpui/kuvo_ui/src/icon.rs:
    /// a test holds these to it): Grok Build kept the id it had as Cursor.
    private static let drawnAs = ["cursor": "grok"]

    @MainActor private static var loaded: [String: NSImage?] = [:]

    @MainActor public static func image(_ service: String) -> NSImage? {
        // (An id is the box's word: letters, digits and dashes, never a path.)
        guard !service.isEmpty, service.allSatisfy({ $0.isASCII && ($0.isLowercase || $0.isNumber || $0 == "-") }), let folder else { return nil }
        if let known = loaded[service] { return known }
        let image = NSImage(contentsOf: folder.appending(path: "\(drawnAs[service] ?? service).svg"))
        image?.isTemplate = true
        loaded[service] = image
        return image
    }
}

/// Kuvo's mark in the menu bar: the app icon's artwork made one colour, with thin gaps where its
/// shapes meet (the user's pick, 11-16), as a template, so macOS draws it as it draws its own icons
/// (light or dark menu bar, selected or not). Its bytes are mac/helper/Assets/kuvo-mark.png's
/// (a test holds them to the file), carried in the
/// program as the helper's bundle has no resources of its own.
public enum MenuBarMark {
    /// The PNG, 54 px square: 18 points at 3x.
    static let png = Data(base64Encoded: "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")!

    /// The size it's drawn at, as the menu bar's own icons are.
    static let points = NSSize(width: 18, height: 18)

    public static func image() -> NSImage {
        let image = NSImage(data: png) ?? NSImage()
        image.size = points
        image.isTemplate = true
        image.accessibilityDescription = "Kuvo"
        return image
    }
}

/// The desktop app's Kuvo Light and Kuvo Dark colours (`gpui/kuvo_ui/src/theme/palette.rs`, #5268).
struct Palette {
    let dark: Bool

    private func hex(_ value: UInt32, _ alpha: Double = 1) -> Color {
        Color(.sRGB, red: Double((value >> 16) & 255) / 255, green: Double((value >> 8) & 255) / 255, blue: Double(value & 255) / 255, opacity: alpha)
    }

    var elevated: Color { dark ? hex(0x26262B) : hex(0xFFFFFF) }
    var border: Color { dark ? hex(0x2B2B30) : hex(0xEBE9E7) }
    var edge: Color { dark ? hex(0x3A3A41) : hex(0xD8D5D2) }
    var text: Color { dark ? hex(0xEDEDF0) : hex(0x1F1D1B) }
    var muted: Color { dark ? hex(0xA8A8B0) : hex(0x5B5855) }
    var faint: Color { dark ? hex(0x7A7A83) : hex(0x6F6C69) }
    var icon: Color { dark ? hex(0x8F8F98) : hex(0x75726F) }
    var hover: Color { dark ? hex(0xFFFFFF, 0x0A / 255) : hex(0x1F1A16, 0x06 / 255) }
    var success: Color { dark ? hex(0x49A876) : hex(0x23884F) }
    var warning: Color { dark ? hex(0xDFA244) : hex(0xD98A00) }
    var warningText: Color { dark ? hex(0xE8B562) : hex(0xA05E00) }
    var danger: Color { dark ? hex(0xEE6E71) : hex(0xCC3137) }

    /// A ring's arc fill, by the box card's tone (green / amber / red, as the Ledger's `tone_color`).
    func fill(_ tone: AccountTone) -> Color {
        switch tone {
        case .calm: success
        case .warning: warning
        case .danger: danger
        case .unknown: muted
        }
    }

    /// A tile's percent and reset line colour: calm quiet, amber/red for attention.
    func subtitle(_ tone: AccountTone) -> Color {
        switch tone {
        case .warning: warningText
        case .danger: danger
        case .calm, .unknown: faint
        }
    }
}

/// What the panel's buttons do.
public struct MenuBarActions {
    /// Opens the desktop app; at one of your computers, or a session there, where it's given.
    public var open: (OpenAt?) -> Void
    public var stop: () -> Void

    public init(open: @escaping (OpenAt?) -> Void, stop: @escaping () -> Void) {
        self.open = open
        self.stop = stop
    }
}

/// The item's panel (#5320, direction B: rings across the top): usage tiles once per account at the
/// top (this Mac's accounts with numbers, grouped from three per agent), then only the computers
/// with work (one-line session rows with project · bot at the right and full title in a tooltip),
/// idle and unreachable computers folded into quiet lines, and then Open Kuvo and Stop.
public struct MenuBarPanel: View {
    public static let width: CGFloat = 340
    /// Computer names and session titles always cut at the end, never in the middle.
    public static let nameTruncation: Text.TruncationMode = .tail

    /// What the panel draws for one active computer.
    public struct ComputerGroup: Equatable, Sendable {
        public var computer: AtWork.Computer
        public var workingCount: Int
        public var shownAsking: [AtWork.Asking]
        public var moreAsking: Int
        public var shownWorking: [AtWork.Session]
        public var moreWorking: Int
    }

    /// The exact rows and tiles the panel renders for a `MenuBarLook`.
    public struct Plan: Equatable, Sendable {
        public var accounts: [UsageTile]
        public var groups: [ComputerGroup]
        public var quiet: [QuietLine]

        /// Total sessions at work accounted for across every displayed computer group.
        public var totalWorking: Int {
            groups.reduce(0) { $0 + $1.workingCount }
        }
    }

    /// How many working session rows each busy computer lists so every computer's header,
    /// count, and `"N more on …"` stay in sight without scrolling.
    public static func sessionCap(workingComputers: Int) -> Int {
        switch workingComputers {
        case ...1: return 5
        case 2...3: return 2
        case 4...6: return 1
        default: return 0
        }
    }

    /// How many asking session rows each computer lists.
    public static func askingCap(askingComputers: Int) -> Int {
        switch askingComputers {
        case ...1: return 5
        case 2...3: return 2
        default: return 1
        }
    }

    /// Splits the top usage tiles into balanced rows of at most three tiles.
    public static func tileRows(for tiles: [UsageTile]) -> [[UsageTile]] {
        guard !tiles.isEmpty else { return [] }
        if tiles.count <= 3 { return [tiles] }
        if tiles.count == 4 { return [Array(tiles[0..<2]), Array(tiles[2..<4])] }
        return stride(from: 0, to: tiles.count, by: 3).map { Array(tiles[$0..<min($0 + 3, tiles.count)]) }
    }

    /// Cleaned session title, falling back to `"A session"` when missing or whitespace-only.
    static func displayTitle(_ raw: String?) -> String {
        let trimmed = raw?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? "A session" : trimmed
    }

    /// Full-title tooltip for a working session row.
    public static func tooltip(for session: AtWork.Session) -> String {
        let title = displayTitle(session.title)
        let place = session.place
        return place.isEmpty ? title : "\(title)\n\(place)"
    }

    /// Full-title tooltip for a session waiting on you.
    public static func tooltip(for asking: AtWork.Asking) -> String {
        let title = displayTitle(asking.title)
        let detail = [asking.place, asking.asks].compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }.joined(separator: " · ")
        return detail.isEmpty ? title : "\(title)\n\(detail)"
    }

    /// Builds the panel's presentation plan directly from `look`.
    public static func plan(for look: MenuBarLook) -> Plan {
        guard look.atWork != nil else { return Plan(accounts: [], groups: [], quiet: []) }
        let active = look.activeComputers
        let workingComputers = active.filter { MenuBarLook.workingCount(of: $0) > 0 }.count
        let askingComputers = active.filter { MenuBarLook.waitingCount(of: $0) > 0 }.count
        let workCap = sessionCap(workingComputers: workingComputers)
        let askCap = askingCap(askingComputers: askingComputers)

        let groups = active.map { computer -> ComputerGroup in
            let workingCount = MenuBarLook.workingCount(of: computer)
            let waitingCount = MenuBarLook.waitingCount(of: computer)
            let shownAsking = Array(computer.asking.prefix(askCap))
            let moreAsking = max(0, waitingCount - shownAsking.count)
            let shownWorking = Array(computer.sessions.prefix(workCap))
            // Only show "N more on <computer>" when rows are listed above it; when heads-only
            // (0 rows), the computer header's "N at work" already accounts for every session.
            let moreWorking = shownWorking.isEmpty ? 0 : max(0, workingCount - shownWorking.count)
            return ComputerGroup(
                computer: computer,
                workingCount: workingCount,
                shownAsking: shownAsking,
                moreAsking: moreAsking,
                shownWorking: shownWorking,
                moreWorking: moreWorking
            )
        }
        return Plan(accounts: look.usageTiles, groups: groups, quiet: look.quietLines)
    }

    let look: MenuBarLook
    let actions: MenuBarActions
    let staticSpinner: Bool
    @Environment(\.colorScheme) private var scheme

    public init(look: MenuBarLook, actions: MenuBarActions, staticSpinner: Bool = false) {
        self.look = look
        self.actions = actions
        self.staticSpinner = staticSpinner
    }

    public var body: some View {
        let p = Palette(dark: scheme == .dark)
        let plan = Self.plan(for: look)
        VStack(alignment: .leading, spacing: 0) {
            if look.atWork == nil {
                TransitionRow(stage: look.stage, staticSpinner: staticSpinner, p: p)
            } else {
                HStack {
                    Text("Kuvo on this Mac").font(.system(size: 13, weight: .semibold)).foregroundStyle(p.text)
                    Spacer()
                    Status(word: look.status, color: p.success, p: p)
                }
                .padding(.horizontal, 10).frame(height: 30)

                if !plan.accounts.isEmpty {
                    VStack(spacing: 0) {
                        ForEach(Array(Self.tileRows(for: plan.accounts).enumerated()), id: \.offset) { _, row in
                            HStack(spacing: 4) {
                                ForEach(Array(row.enumerated()), id: \.offset) { _, tile in
                                    RingTile(tile: tile, p: p)
                                }
                            }
                            .padding(.horizontal, 4)
                        }
                    }
                }

                Hairline(p: p)

                ForEach(Array(plan.groups.enumerated()), id: \.offset) { index, group in
                    if index > 0 { Spacer().frame(height: 4) }
                    ComputerGroupView(group: group, staticSpinner: staticSpinner, p: p, open: actions.open)
                }

                if !plan.groups.isEmpty, !plan.quiet.isEmpty {
                    Spacer().frame(height: 2)
                }

                if !plan.quiet.isEmpty {
                    QuietLinesView(lines: plan.quiet, p: p)
                }
            }

            Hairline(p: p)
            ActionRow(symbol: "macwindow", title: "Open Kuvo", shortcut: "⌘O", tint: p.text, p: p) { actions.open(nil) }
                .keyboardShortcut("o", modifiers: .command)
            ActionRow(symbol: "stop.circle", title: "Stop Kuvo on this Mac…", shortcut: nil, tint: p.text, p: p, action: actions.stop)
                .disabled(!look.canStop)
                .opacity(look.canStop ? 1 : 0.5)
        }
        .padding(6)
        .frame(width: Self.width)
        .background(p.elevated)
    }
}

/// Starting or stopping row while this Mac's box isn't answering.
private struct TransitionRow: View {
    let stage: MenuBarLook.Stage
    let staticSpinner: Bool
    let p: Palette
    var body: some View {
        HStack(spacing: 9) {
            if stage == .stopping {
                Circle().fill(p.faint).frame(width: 6, height: 6).frame(width: 14)
                Text("Kuvo on this Mac is stopping…").font(.system(size: 13)).foregroundStyle(p.muted)
            } else {
                Spinner(p: p, staticFrame: staticSpinner).frame(width: 14)
                Text("Kuvo on this Mac is starting…").font(.system(size: 13)).foregroundStyle(p.text)
            }
            Spacer()
        }
        .padding(.horizontal, 10).frame(height: 34)
    }
}

/// A dot and a word: how Kuvo on this Mac stands.
private struct Status: View {
    let word: String
    let color: Color
    let p: Palette
    var body: some View {
        HStack(spacing: 5) {
            Circle().fill(color).frame(width: 6, height: 6)
            Text(word).font(.system(size: 12)).foregroundStyle(p.muted)
        }
        .accessibilityElement(children: .combine)
    }
}

/// One active computer: its head (name cut at the end, "This Mac" tag, "N at work"), its sessions
/// waiting on you, its sessions at work, and any remaining count.
private struct ComputerGroupView: View {
    let group: MenuBarPanel.ComputerGroup
    let staticSpinner: Bool
    let p: Palette
    let open: (OpenAt?) -> Void

    private var computer: AtWork.Computer { group.computer }

    private func at(_ session: String? = nil) -> OpenAt {
        OpenAt(computer: computer.isHere ? nil : computer.key, session: session)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Hovered(p: p, action: { open(at()) }) {
                HStack(spacing: 0) {
                    Image(systemName: computer.kind == "mac" ? "laptopcomputer" : "server.rack")
                        .font(.system(size: 11, weight: .regular))
                        .foregroundStyle(p.icon)
                        .frame(width: 14)
                    Spacer().frame(width: 7)
                    Text(computer.name)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                        .truncationMode(MenuBarPanel.nameTruncation)
                        .layoutPriority(2)
                    if computer.isHere {
                        Spacer().frame(width: 7)
                        Text("This Mac")
                            .font(.system(size: 12))
                            .foregroundStyle(p.faint)
                            .lineLimit(1)
                            .fixedSize()
                            .layoutPriority(1)
                    }
                    Spacer(minLength: group.workingCount > 0 ? 8 : 0)
                    if group.workingCount > 0 {
                        Text("\(group.workingCount) at work")
                            .font(.system(size: 12).monospacedDigit())
                            .foregroundStyle(p.faint)
                            .fixedSize()
                            .layoutPriority(3)
                    }
                }
                .padding(.horizontal, 10).frame(height: 30)
            }
            .help(computer.name)
            .accessibilityLabel(spokenName)
            .accessibilityHint("Opens it in Kuvo")

            ForEach(group.shownAsking, id: \.id) { asking in
                let title = MenuBarPanel.displayTitle(asking.title)
                let trimmedAsks = asking.asks?.trimmingCharacters(in: .whitespacesAndNewlines)
                let asks = trimmedAsks.flatMap { $0.isEmpty ? nil : $0 }
                Hovered(p: p, action: { open(at(asking.id)) }) {
                    OneLineRow(
                        title: title,
                        trailing: asks ?? (asking.place.isEmpty ? nil : asking.place),
                        trailingColor: asks != nil ? p.warningText : p.faint,
                        p: p
                    ) {
                        Circle().fill(p.warning).frame(width: 7, height: 7)
                    }
                }
                .help(MenuBarPanel.tooltip(for: asking))
                .accessibilityLabel([title, asks ?? "waits on you", asking.place.isEmpty ? nil : asking.place].compactMap { $0 }.joined(separator: ", "))
            }

            if group.moreAsking > 0 {
                let text = group.shownAsking.isEmpty
                    ? "\(group.moreAsking) waiting on \(computer.name)"
                    : "\(group.moreAsking) more waiting on \(computer.name)"
                MoreLine(text: text, p: p)
            }

            ForEach(group.shownWorking, id: \.id) { session in
                let title = MenuBarPanel.displayTitle(session.title)
                let place = session.place
                Hovered(p: p, action: { open(at(session.id)) }) {
                    OneLineRow(
                        title: title,
                        trailing: place.isEmpty ? nil : place,
                        trailingColor: p.faint,
                        p: p
                    ) {
                        Spinner(p: p, staticFrame: staticSpinner)
                    }
                }
                .help(MenuBarPanel.tooltip(for: session))
                .accessibilityLabel([title, "at work", place.isEmpty ? nil : place].compactMap { $0 }.joined(separator: ", "))
            }

            if group.moreWorking > 0 {
                MoreLine(text: "\(group.moreWorking) more on \(computer.name)", p: p)
            }
        }
    }

    private var spokenName: String {
        var parts = [computer.name]
        if computer.isHere { parts.append("this Mac") }
        if group.workingCount > 0 { parts.append("\(group.workingCount) at work") }
        return parts.joined(separator: ", ")
    }
}

/// Measures its child at its natural width, capped at `maxWidth`, so short trailing labels don't
/// reserve unused space away from the session title.
private struct CappedWidth: Layout {
    let maxWidth: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let view = subviews.first else { return .zero }
        let cap = min(proposal.width ?? maxWidth, maxWidth)
        let size = view.sizeThatFits(ProposedViewSize(width: cap, height: proposal.height))
        return CGSize(width: min(size.width, cap), height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let view = subviews.first else { return }
        view.place(at: bounds.origin, proposal: ProposedViewSize(width: bounds.width, height: bounds.height))
    }
}

/// One-line session row: lead indicator, title cut at the end, and project · bot (or what it asks) at the right.
private struct OneLineRow<Lead: View>: View {
    let title: String
    let trailing: String?
    let trailingColor: Color
    let p: Palette
    @ViewBuilder let lead: () -> Lead

    var body: some View {
        let hasTrailing = trailing.map { !$0.isEmpty } ?? false
        HStack(spacing: 0) {
            lead().frame(width: 14)
            Spacer().frame(width: 9)
            Text(title)
                .font(.system(size: 13))
                .foregroundStyle(p.text)
                .lineLimit(1)
                .truncationMode(MenuBarPanel.nameTruncation)
            Spacer(minLength: hasTrailing ? 10 : 0)
            if let trailing, !trailing.isEmpty {
                CappedWidth(maxWidth: 120) {
                    Text(trailing)
                        .font(.system(size: 12))
                        .foregroundStyle(trailingColor)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .layoutPriority(1)
            }
        }
        .padding(.horizontal, 10).frame(height: 28)
        .accessibilityElement(children: .combine)
    }
}

private struct MoreLine: View {
    let text: String
    let p: Palette
    var body: some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundStyle(p.faint)
            .lineLimit(1)
            .truncationMode(.tail)
            .padding(.leading, 33)
            .padding(.trailing, 10)
            .frame(height: 24, alignment: .leading)
    }
}

/// Folded quiet lines for idle, reaching, older, and away computers.
private struct QuietLinesView: View {
    let lines: [QuietLine]
    let p: Palette
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                HStack(spacing: 9) {
                    Circle().fill(dotColor(line)).frame(width: 6, height: 6).frame(width: 14)
                    Text(line.words)
                        .font(.system(size: 12))
                        .foregroundStyle(p.faint)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 10).frame(height: 26)
                .help(line.words)
                .accessibilityElement(children: .combine)
            }
        }
    }

    private func dotColor(_ line: QuietLine) -> Color {
        switch line {
        case .idle, .everywhere, .background: p.success
        case .reaching: p.warning
        case .away, .older: p.faint
        }
    }
}

/// A row that opens something: highlighted under the pointer, as the panel's actions are.
private struct Hovered<Content: View>: View {
    let p: Palette
    let action: () -> Void
    @ViewBuilder let content: () -> Content
    @State private var hovered = false
    var body: some View {
        Button(action: action) {
            content()
                .contentShape(Rectangle())
                .background(RoundedRectangle(cornerRadius: 6).fill(hovered ? p.hover : .clear))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}

private struct Hairline: View {
    let p: Palette
    var body: some View {
        Rectangle().fill(p.border).frame(height: 1).padding(.horizontal, 10).padding(.vertical, 4)
    }
}

private struct ActionRow: View {
    let symbol: String
    let title: String
    let shortcut: String?
    let tint: Color
    let p: Palette
    let action: () -> Void
    @State private var hovered = false
    var body: some View {
        Button(action: action) {
            HStack(spacing: 9) {
                Image(systemName: symbol).font(.system(size: 12, weight: .light)).foregroundStyle(p.icon).frame(width: 14)
                Text(title).font(.system(size: 13)).foregroundStyle(tint)
                Spacer()
                if let shortcut { Text(shortcut).font(.system(size: 12)).foregroundStyle(p.faint) }
            }
            .padding(.horizontal, 10).frame(height: 28)
            .contentShape(Rectangle())
            .background(RoundedRectangle(cornerRadius: 6).fill(hovered ? p.hover : .clear))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}

/// A turning arc, as the desktop app's spinner.
private struct Spinner: View {
    let p: Palette
    var staticFrame = false
    @Environment(\.accessibilityReduceMotion) private var still
    var body: some View {
        if staticFrame || still {
            ring(turn: 0)
        } else {
            TimelineView(.animation(paused: false)) { time in
                let turn = time.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 1) * 360
                ring(turn: turn)
            }
        }
    }

    private func ring(turn: Double) -> some View {
        ZStack {
            Circle().stroke(p.edge, lineWidth: 1.5)
            Arc(used: 0.3).stroke(p.icon, style: StrokeStyle(lineWidth: 1.5, lineCap: .round)).rotationEffect(.degrees(turn))
        }
        .frame(width: 11, height: 11)
        .accessibilityHidden(true)
    }
}

struct Arc: Shape {
    var used: Double
    func path(in rect: CGRect) -> Path {
        var path = Path()
        path.addArc(center: CGPoint(x: rect.midX, y: rect.midY), radius: rect.width / 2, startAngle: .degrees(-90), endAngle: .degrees(-90 + 360 * min(max(used, 0), 1)), clockwise: false)
        return path
    }
}

/// One usage tile across the top: double ring, account name (with faint count when grouped), and "% · reset".
private struct RingTile: View {
    let tile: UsageTile
    let p: Palette
    var body: some View {
        VStack(spacing: 5) {
            RingsView(service: tile.service, rings: tile.rings, p: p)
            HStack(spacing: 4) {
                Text(tile.name)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
                if let count = tile.count, count > 1 {
                    Text("\(count)")
                        .font(.system(size: 11).monospacedDigit())
                        .foregroundStyle(p.faint)
                        .fixedSize()
                }
            }
            Text(tile.subtitle)
                .font(.system(size: 11).monospacedDigit())
                .foregroundStyle(p.subtitle(tile.tone))
                .lineLimit(1)
                .truncationMode(.tail)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 8)
        .help(tile.name)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(tile.spoken)
    }
}

/// An account's double rings: short window outside, long inside, each filled with what's left and
/// coloured by the box card's tone. Never renders an empty ring with no numbers.
private struct RingsView: View {
    let service: String
    let rings: [UsageTile.ArcRing]
    let p: Palette
    let size: CGFloat = 36
    let stroke: CGFloat = 3

    var body: some View {
        ZStack {
            ForEach(Array(rings.enumerated()), id: \.offset) { index, ring in
                let side = size - (stroke + 1.5) * 2 * CGFloat(index)
                let track = ring.tone == .danger ? p.danger.opacity(0.24) : (p.dark ? p.edge : p.border)
                ZStack {
                    Circle().stroke(track, lineWidth: stroke)
                    if ring.left > 0.005 {
                        Arc(used: ring.left).stroke(p.fill(ring.tone), style: StrokeStyle(lineWidth: stroke, lineCap: .round))
                    }
                }
                .frame(width: side - stroke, height: side - stroke)
            }
            let inner = size - (stroke + 1.5) * 2 * CGFloat(max(rings.count - 1, 0)) - stroke * 2
            if let mark = ServiceMark.image(service) {
                Image(nsImage: mark)
                    .renderingMode(.template)
                    .resizable()
                    .scaledToFit()
                    .frame(width: inner * 0.6, height: inner * 0.6)
                    .foregroundStyle(p.muted)
            } else {
                Text(service.prefix(1).uppercased())
                    .font(.system(size: inner * 0.42, weight: .semibold))
                    .foregroundStyle(p.muted)
            }
        }
        .frame(width: size, height: size)
    }
}
#endif
