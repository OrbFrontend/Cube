import AppKit
// Simulates the user pressing Esc, but only while Google Chrome is frontmost.
guard NSWorkspace.shared.frontmostApplication?.bundleIdentifier == "com.google.Chrome" else { print("Chrome not frontmost; not sending Esc"); exit(1) }
for down in [true, false] { CGEvent(keyboardEventSource: nil, virtualKey: 53, keyDown: down)!.post(tap: .cghidEventTap); usleep(30_000) }
print("Esc sent")
