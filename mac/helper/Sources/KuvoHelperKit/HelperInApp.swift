#if os(macOS)
import Darwin
import Foundation

/// The copy of Kuvo Helper in Kuvo.app (`KuvoHelperInApp`, docs/architecture/mac-permissions.md): it
/// has macOS list Kuvo Helper for everyone on this Mac. macOS knows a copy once that copy itself has
/// asked, so it's started for a moment before the list in System Settings opens.
enum HelperInApp {
    static func place(in app: URL) -> URL { app.appending(path: "Contents/Library").appending(path: BoxHelperBundle.bundleName) }

    /// Whether everyone on this Mac can read it there. One only you can (Kuvo.app in your own folder)
    /// is never started: macOS would find that one for everyone, and drop Kuvo Helper from their lists.
    static func isForEveryone(_ bundle: URL) -> Bool {
        // (Where it really is: a link can lead into a folder of your own. A disk image's goes with it.)
        var folder = bundle.resolvingSymlinksInPath()
        guard !folder.path.hasPrefix("/Volumes/") else { return false }
        func allows(_ url: URL, _ bits: mode_t) -> Bool {
            var about = stat()
            return stat(url.path(percentEncoded: false), &about) == 0 && about.st_mode & bits == bits
        }
        guard allows(folder, 0o005), allows(folder.appending(path: "Contents"), 0o005), allows(folder.appending(path: "Contents/Info.plist"), 0o004) else { return false }
        while folder.path != "/" {
            folder = folder.deletingLastPathComponent()
            guard allows(folder, 0o001) else { return false }
        }
        return true
    }

    /// Starts the one `app` carries, where it's Kuvo Helper itself (`isGenuine`) and for everyone.
    static func ask(in app: URL, helper: String, opener: String) async {
        let bundle = place(in: app)
        #if DEBUG
        let adHoc = true
        #else
        let adHoc = false
        #endif
        guard isForEveryone(bundle), BoxHelperBundle.isGenuine(bundle, identifier: helper, adHocMatch: adHoc) else { return }
        // (By its own path, never by its ID; `-n`: whatever else of its ID runs, as this one does.)
        _ = try? await ShortCommand.run(opener, ["-n", "-g", "-a", bundle.path(percentEncoded: false), "--args", "ask"], limit: .seconds(2))
    }
}
#endif
