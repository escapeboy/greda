// Draws the app icon and writes macos/Greda.icns.
// Usage: swift macos/scripts/make-icon.swift macos/Greda.icns
import AppKit

func color(_ hex: Int) -> CGColor {
    CGColor(srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255,
            blue: CGFloat(hex & 255) / 255, alpha: 1)
}

// On the 1024-point canvas of macOS icons: an 824-point tile with a margin for the shadow.
func draw(_ c: CGContext) {
    let tile = CGPath(roundedRect: CGRect(x: 100, y: 100, width: 824, height: 824),
                      cornerWidth: 186, cornerHeight: 186, transform: nil)
    c.saveGState()
    c.setShadow(offset: CGSize(width: 0, height: -10), blur: 24, color: CGColor(gray: 0, alpha: 0.35))
    c.addPath(tile)
    c.setFillColor(color(0x111827))
    c.fillPath()
    c.restoreGState()
    c.saveGState()
    c.addPath(tile)
    c.clip()
    let sky = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB)!,
                         colors: [color(0x2B3A67), color(0x111827)] as CFArray, locations: [0, 1])!
    c.drawLinearGradient(sky, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])
    c.restoreGState()

    // One symbol and what calls it, in the colours of the provenance bar.
    let root = CGPoint(x: 330, y: 512)
    let callers: [(CGPoint, Int)] = [(CGPoint(x: 700, y: 716), 0x60A5FA), (CGPoint(x: 740, y: 512), 0x2DD4BF),
                                     (CGPoint(x: 700, y: 308), 0xA78BFA)]
    c.setLineWidth(34)
    c.setLineCap(.round)
    for (p, hex) in callers {
        c.move(to: root)
        c.addCurve(to: p, control1: CGPoint(x: 520, y: 512), control2: CGPoint(x: 520, y: p.y))
        c.setStrokeColor(color(hex))
        c.strokePath()
    }
    func dot(_ p: CGPoint, _ r: CGFloat, _ hex: Int) {
        c.setFillColor(color(hex))
        c.fillEllipse(in: CGRect(x: p.x - r, y: p.y - r, width: 2 * r, height: 2 * r))
    }
    for (p, hex) in callers { dot(p, 62, hex) }
    dot(root, 104, 0xFFFFFF)
}

func png(_ size: Int) -> Data {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8,
                               samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                               colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    let c = NSGraphicsContext(bitmapImageRep: rep)!.cgContext
    c.scaleBy(x: CGFloat(size) / 1024, y: CGFloat(size) / 1024)
    draw(c)
    return rep.representation(using: .png, properties: [:])!
}

let out = URL(fileURLWithPath: CommandLine.arguments[1])
let set = FileManager.default.temporaryDirectory.appendingPathComponent("greda-\(getpid()).iconset")
try FileManager.default.createDirectory(at: set, withIntermediateDirectories: true)
for size in [16, 32, 128, 256, 512] {
    try png(size).write(to: set.appendingPathComponent("icon_\(size)x\(size).png"))
    try png(size * 2).write(to: set.appendingPathComponent("icon_\(size)x\(size)@2x.png"))
}
let tool = Process()
tool.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
tool.arguments = ["-c", "icns", set.path, "-o", out.path]
try tool.run()
tool.waitUntilExit()
try FileManager.default.removeItem(at: set)
exit(tool.terminationStatus)
