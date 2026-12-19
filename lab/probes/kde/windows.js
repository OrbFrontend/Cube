// KWin script: print the window list as one JSON line, tagged so it can be found in the journal.
const a = workspace.activeWindow;
const out = workspace.windowList().filter(w => w.normalWindow || w.dialog).map(w => ({
  id: w.internalId.toString(), pid: w.pid, cls: w.resourceClass, caption: w.caption,
  x: w.frameGeometry.x, y: w.frameGeometry.y, w: w.frameGeometry.width, h: w.frameGeometry.height,
  active: w === a, minimized: w.minimized, x11: !!w.x11 || w.windowId > 0, desktopFile: w.desktopFileName,
}));
print("CUBEPROBE " + JSON.stringify({ screens: workspace.screens.map(s => ({name: s.name, x: s.geometry.x, y: s.geometry.y, w: s.geometry.width, h: s.geometry.height, scale: s.devicePixelRatio})), windows: out }));
