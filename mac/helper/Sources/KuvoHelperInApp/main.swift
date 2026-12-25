// The copy of Kuvo Helper in Kuvo.app (Contents/Library), for macOS alone: System Settings lists Kuvo
// Helper by the one copy macOS finds for its ID, on the whole Mac, and leaves it out where the person
// at the screen can't read that one (another user's). This one everyone can read
// (docs/architecture/mac-permissions.md). It keeps no box, and never stays: whatever opens it, it has
// Kuvo Helper run in its launch job, and ends.
#if os(macOS)
import ApplicationServices
import Foundation
import KuvoHelperJob

let words = Array(CommandLine.arguments.dropFirst())
#if DEBUG
// A test's build asks macOS nothing, and reaches launchd, `open` and your home only as the test has them.
let own = ProcessInfo.processInfo.environment
guard let tools = own["KUVO_TEST_UNINSTALL_TOOLS"], let home = own["HOME"] else { exit(2) }
let (launchctl, opener) = (tools + "/launchctl", tools + "/open")
#else
let (launchctl, opener) = ("/bin/launchctl", "/usr/bin/open")
let home = getpwuid(getuid()).flatMap { $0.pointee.pw_dir }.map { String(cString: $0) } ?? "/"
#endif

// `ask`, as Kuvo Helper starts it: each is asked of macOS without a question to you, which is what has
// macOS know this copy.
if words == ["ask"] {
    #if DEBUG
    HelperJob.run(opener, ["asked"])
    #else
    _ = AXIsProcessTrusted()
    _ = CGPreflightScreenCaptureAccess()
    let file = open(home + "/Library/Application Support/com.apple.TCC/TCC.db", O_RDONLY | O_CLOEXEC)
    if file >= 0 { close(file) }
    #endif
    exit(0)
}
#if !DEBUG
// (Another build's, with an ID of its own, has no job of its own to start.)
guard Bundle.main.bundleIdentifier == "run.kuvo.code.box" else { exit(0) }
#endif
if !HelperJob.runs(launchctl: launchctl) {
    // Its job is off in Login Items: your own Kuvo Helper runs the box until you log out. (`-n`: this
    // one, of the same ID, still runs.)
    let helper = home + "/.kuvo-code/bin/Kuvo Helper.app"
    if FileManager.default.fileExists(atPath: helper) { HelperJob.run(opener, ["-n", "-g", helper]) }
}
exit(0)
#endif
