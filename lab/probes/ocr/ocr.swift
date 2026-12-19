import Vision
import AppKit
// usage: ocr <image>...  → JSON lines {file, w, h, items:[{text, x, y, w, h}]} (pixels, top-left origin)
for path in CommandLine.arguments.dropFirst() {
    guard let img = NSImage(contentsOfFile: path), let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { continue }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    try? VNImageRequestHandler(cgImage: cg, options: [:]).perform([req])
    let W = Double(cg.width), H = Double(cg.height)
    var items: [[String: Any]] = []
    for o in req.results ?? [] {
        guard let t = o.topCandidates(1).first else { continue }
        let b = o.boundingBox
        items.append(["text": t.string, "x": b.minX * W, "y": (1 - b.maxY) * H, "w": b.width * W, "h": b.height * H])
    }
    let out: [String: Any] = ["file": path, "w": W, "h": H, "items": items]
    print(String(data: try! JSONSerialization.data(withJSONObject: out), encoding: .utf8)!)
}
