// Prints, as JSON, the on-screen windows the macOS window server lists for one
// process. Unlike System Events this needs no permission.
import CoreGraphics
import Foundation

let pid = Int(CommandLine.arguments[1])!
let windows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
let own: [String] = windows.compactMap { window in
    guard window[kCGWindowOwnerPID as String] as? Int == pid,
          let bounds = window[kCGWindowBounds as String] as? [String: Double]
    else { return nil }
    return "\(Int(bounds["Width"] ?? 0))x\(Int(bounds["Height"] ?? 0))"
}
print(String(data: try! JSONSerialization.data(withJSONObject: own), encoding: .utf8)!)
