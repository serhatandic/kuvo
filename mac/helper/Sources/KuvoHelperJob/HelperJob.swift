#if os(macOS)
import Darwin
import Foundation

/// The launch job Kuvo Helper runs this Mac's box in, as a Kuvo Helper opened outside it (System
/// Settings' Quit & Reopen, you) has launchd run it there. It keeps no box itself: Kuvo Helper and its
/// copy in Kuvo.app (`KuvoHelperInApp`) both do this.
public enum HelperJob {
    public static let label = "run.kuvo.code.machine"

    /// Has launchd run the job, and says whether it runs: one that's ending (Quit & Reopen opens
    /// the next as the one before goes) is waited for, as launchd starts nothing beside it. False
    /// where launchd won't run it (Login Items has it off).
    public static func runs(launchctl: String = "/bin/launchctl", within: TimeInterval = 6) -> Bool {
        let service = "gui/\(getuid())/\(label)"
        let end = Date().addingTimeInterval(within)
        guard let before = pid(of: service, launchctl) else { return kicked(service, launchctl) }
        // (Still the one that ran as this was opened, for as long as an ending one may take: it stays.)
        while Date() < end {
            usleep(300_000)
            if pid(of: service, launchctl) != before { return kicked(service, launchctl) }
        }
        return true
    }

    /// (Where it runs already, launchd leaves it as it is.)
    private static func kicked(_ service: String, _ launchctl: String) -> Bool {
        run(launchctl, ["kickstart", service])?.status == 0
    }

    private static func pid(of service: String, _ launchctl: String) -> Int32? {
        guard let said = run(launchctl, ["print", service]), said.status == 0 else { return nil }
        for line in said.output.split(separator: "\n") {
            let line = line.trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("pid = ") { return Int32(line.dropFirst("pid = ".count)) }
        }
        return nil
    }

    /// `program` run to its end; nil where it can't be started.
    @discardableResult
    public static func run(_ program: String, _ arguments: [String]) -> (status: Int32, output: String)? {
        let process = Process(), output = Pipe()
        process.executableURL = URL(filePath: program)
        process.arguments = arguments
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        do { try process.run() } catch { return nil }
        let said = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return (process.terminationStatus, String(decoding: said, as: UTF8.self))
    }
}
#endif
