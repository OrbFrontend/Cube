// Print each normal window's client, frame and buffer geometry (lab 47).
var o = workspace.stackingOrder;
for (var i = 0; i < o.length; i++) {
  var w = o[i];
  if (!(w.normalWindow || w.dialog)) continue;
  var c = w.clientGeometry, f = w.frameGeometry, b = w.bufferGeometry;
  console.info("CSDPROBE " + w.pid + " " + w.resourceClass +
    " client=" + c.x + "," + c.y + " " + c.width + "x" + c.height +
    " frame=" + f.x + "," + f.y + " " + f.width + "x" + f.height +
    " buffer=" + b.x + "," + b.y + " " + b.width + "x" + b.height);
}
