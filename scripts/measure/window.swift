// Prints "ready", reads a process id, then prints "<window id> <width>x<height>"
// as soon as the window server lists an on-screen app window of that process.
import CoreGraphics
import Foundation

// With "display": switches the screen to its smallest mode of at least
// 1920x1080 for this login session, and prints what it is then.
if CommandLine.arguments.dropFirst().first == "display" {
    let screen = CGMainDisplayID()
    let modes = CGDisplayCopyAllDisplayModes(screen, nil) as? [CGDisplayMode] ?? []
    let fitting = modes.filter { $0.width >= 1920 && $0.height >= 1080 }
    if let mode = fitting.min(by: { $0.width * $0.height < $1.width * $1.height }) {
        var configuration: CGDisplayConfigRef?
        CGBeginDisplayConfiguration(&configuration)
        CGConfigureDisplayWithDisplayMode(configuration, screen, mode, nil)
        CGCompleteDisplayConfiguration(configuration, .forSession)
    }
    print("screen \(CGDisplayPixelsWide(screen))x\(CGDisplayPixelsHigh(screen))")
    exit(0)
}

print("ready")
fflush(stdout)
guard let line = readLine(), let pid = Int(line) else { exit(2) }

let deadline = Date().addingTimeInterval(60)
while Date() < deadline {
    let windows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
    for window in windows {
        // Layer 0 holds ordinary windows; a menu bar icon is on a higher one.
        guard window[kCGWindowOwnerPID as String] as? Int == pid,
              window[kCGWindowLayer as String] as? Int == 0,
              let id = window[kCGWindowNumber as String] as? Int,
              let bounds = window[kCGWindowBounds as String] as? [String: Double],
              let width = bounds["Width"], let height = bounds["Height"], width >= 400
        else { continue }
        print("\(id) \(Int(width))x\(Int(height))")
        exit(0)
    }
    usleep(5000)
}
exit(1)
