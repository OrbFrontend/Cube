import CoreGraphics
import Foundation
// Simulates the user's pause gesture: right Option tapped twice, from a different process.
for _ in 0..<2 {
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: 61, keyDown: down)!
        e.type = .flagsChanged
        e.flags = down ? [.maskAlternate] : []
        e.post(tap: .cghidEventTap)
        usleep(60_000)
    }
    usleep(120_000)
}
