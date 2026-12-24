import AppKit

let folder = URL(fileURLWithPath: CommandLine.arguments[1])
for size in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let side = size * scale
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: side, pixelsHigh: side,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        let context = NSGraphicsContext(bitmapImageRep: bitmap)!
        NSGraphicsContext.current = context
        context.cgContext.scaleBy(x: CGFloat(side) / 100, y: CGFloat(side) / 100)
        let shape = NSBezierPath(roundedRect: NSRect(x: 5, y: 5, width: 90, height: 90),
                                 xRadius: 21, yRadius: 21)
        NSGradient(starting: NSColor(red: 0.04, green: 0.12, blue: 0.2, alpha: 1),
                   ending: NSColor(red: 0.07, green: 0.4, blue: 0.43, alpha: 1))!
            .draw(in: shape, angle: 70)
        let heights: [CGFloat] = [13, 32, 55, 34, 18, 34, 55, 32, 13]
        for (i, h) in heights.enumerated() {
            (i == 4 ? NSColor.white : NSColor(red: 0.4, green: 0.96, blue: 0.85, alpha: 1)).setFill()
            NSBezierPath(roundedRect: NSRect(x: 15 + CGFloat(i)*8, y: 50-h/2, width: 6, height: h),
                         xRadius: 3, yRadius: 3).fill()
        }
        NSGraphicsContext.current = nil
        let name = "icon_\(size)x\(size)" + (scale == 2 ? "@2x" : "") + ".png"
        try bitmap.representation(using: .png, properties: [:])!.write(to: folder.appendingPathComponent(name))
    }
}
