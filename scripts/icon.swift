// Draws the app icon (1024×1024 PNG): dark squircle in the palette, accent chat bubble
// with a small branch mark — conversations as trees.
import AppKit

let size: CGFloat = 1024
let out = CommandLine.arguments[1]
let img = NSImage(size: NSSize(width: size, height: size))
img.lockFocus()
let ctx = NSGraphicsContext.current!.cgContext

// macOS icon grid: 824pt body centred in 1024 with ~185pt corner radius.
let body = CGRect(x: 100, y: 100, width: 824, height: 824)
let squircle = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.saveGState()
ctx.addPath(squircle); ctx.clip()
let bg = CGGradient(colorsSpace: CGColorSpaceCreateDeviceRGB(),
                    colors: [NSColor(srgbRed: 0x1e/255, green: 0x22/255, blue: 0x27/255, alpha: 1).cgColor,
                             NSColor(srgbRed: 0x07/255, green: 0x09/255, blue: 0x0d/255, alpha: 1).cgColor] as CFArray,
                    locations: [0, 1])!
ctx.drawLinearGradient(bg, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])
ctx.restoreGState()

let accent = NSColor(srgbRed: 0x8f/255, green: 0x8f/255, blue: 0xff/255, alpha: 1)
// Chat bubble.
let bubble = NSBezierPath(roundedRect: NSRect(x: 262, y: 360, width: 500, height: 370), xRadius: 110, yRadius: 110)
bubble.move(to: NSPoint(x: 350, y: 380))
bubble.line(to: NSPoint(x: 300, y: 270))
bubble.line(to: NSPoint(x: 450, y: 362))
accent.setFill(); bubble.fill()

// Branch mark inside the bubble, in the background colour.
let ink = NSColor(srgbRed: 0x07/255, green: 0x09/255, blue: 0x0d/255, alpha: 1)
ink.setStroke(); ink.setFill()
let line = NSBezierPath(); line.lineWidth = 34; line.lineCapStyle = .round
line.move(to: NSPoint(x: 430, y: 470)); line.line(to: NSPoint(x: 430, y: 640))
line.move(to: NSPoint(x: 430, y: 520)); line.curve(to: NSPoint(x: 600, y: 610), controlPoint1: NSPoint(x: 430, y: 590), controlPoint2: NSPoint(x: 600, y: 560))
line.stroke()
for p in [NSPoint(x: 430, y: 455), NSPoint(x: 430, y: 650), NSPoint(x: 600, y: 625)] {
    NSBezierPath(ovalIn: NSRect(x: p.x - 38, y: p.y - 38, width: 76, height: 76)).fill()
}
img.unlockFocus()

let rep = NSBitmapImageRep(data: img.tiffRepresentation!)!
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
