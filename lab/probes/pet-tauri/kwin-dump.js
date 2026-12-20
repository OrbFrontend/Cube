// Prints what KWin knows about the probe window (and which window is active).
for (const w of workspace.windowList()) {
    if (w.caption.toLowerCase().indexOf("pet") < 0 && w !== workspace.activeWindow) continue;
    print("PETPROBE " + JSON.stringify({
        caption: w.caption, pid: w.pid, active: w === workspace.activeWindow,
        keepAbove: w.keepAbove, skipTaskbar: w.skipTaskbar, onAllDesktops: w.onAllDesktops,
        x11: w.x11 === undefined ? null : w.x11, wayland: !!w.wayland ? true : (w.x11 ? false : null),
        geo: [w.frameGeometry.x, w.frameGeometry.y, w.frameGeometry.width, w.frameGeometry.height],
        layer: w.layer, wantsInput: w.wantsInput, acceptsFocus: w.acceptsFocus, resourceClass: w.resourceClass }));
}
