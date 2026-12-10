import AppKit

let arguments = CommandLine.arguments
guard arguments.count == 4, ["downany", "lanlink"].contains(arguments[1]), let scale = Int(arguments[2]), (1...2).contains(scale) else {
    fputs("usage: swift render-dmg-background.swift downany|lanlink 1|2 output.png\n", stderr)
    exit(2)
}
let downany = arguments[1] == "downany"
let width = 640
let height = 384
let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: width * scale, pixelsHigh: height * scale,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
bitmap.size = NSSize(width: width, height: height)
let context = NSGraphicsContext(bitmapImageRep: bitmap)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = context
let rect = NSRect(x: 0, y: 0, width: width, height: height)
func color(_ rgb: Int, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat((rgb >> 16) & 255) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
        blue: CGFloat(rgb & 255) / 255, alpha: alpha)
}
let ink = color(downany ? 0x15274A : 0x13394D)
let support = color(downany ? 0x304D70 : 0x24586C)
let accent = color(downany ? 0x3D64BD : 0x197E92)
NSGradient(colors: [color(0xF9FCFF), color(downany ? 0xDCEBFF : 0xD9F2F4)])!.draw(in: rect, angle: 315)
func centered(_ text: String, _ y: CGFloat, _ size: CGFloat, _ weight: NSFont.Weight, _ fill: NSColor) {
    let value = NSAttributedString(string: text, attributes: [.font: NSFont.systemFont(ofSize: size, weight: weight), .foregroundColor: fill])
    value.draw(at: NSPoint(x: (640 - value.size().width) / 2, y: y))
}
centered(downany ? "Downany · 百纳" : "LANLink", 290, 40, .bold, ink)
centered("把左侧图标拖到右侧「应用程序」文件夹，完成安装", 254, 15, .medium, support)

for center in [CGFloat(174), CGFloat(466)] {
    let chip = NSBezierPath(roundedRect: NSRect(x: center - 63, y: 78, width: 126, height: 126), xRadius: 29, yRadius: 29)
    color(0xFFFFFF, 0.68).setFill()
    chip.fill()
    color(0xFFFFFF, 0.98).setStroke()
    chip.lineWidth = 1
    chip.stroke()
}

let arrow = NSBezierPath()
arrow.move(to: NSPoint(x: 298, y: 141))
arrow.line(to: NSPoint(x: 341, y: 141))
arrow.move(to: NSPoint(x: 329, y: 153))
arrow.line(to: NSPoint(x: 341, y: 141))
arrow.line(to: NSPoint(x: 329, y: 129))
accent.setStroke()
arrow.lineWidth = 4
arrow.lineCapStyle = .round
arrow.lineJoinStyle = .round
arrow.stroke()

NSGraphicsContext.restoreGraphicsState()
try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: arguments[3]))
