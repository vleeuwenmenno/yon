// Render the yon prompt into an opaque square. iOS supplies the corner mask.
import AppKit

let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: 1024, height: 1024, bitsPerComponent: 8, bytesPerRow: 0,
                    space: space, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
func rgb(_ n: Int) -> CGColor {
    CGColor(colorSpace: space, components: [CGFloat(n >> 16) / 255,
        CGFloat((n >> 8) & 255) / 255, CGFloat(n & 255) / 255, 1])!
}
func wash(_ a: Int, _ b: Int, _ start: CGPoint, _ end: CGPoint) {
    let gradient = CGGradient(colorsSpace: space, colors: [rgb(a), rgb(b)] as CFArray, locations: nil)!
    ctx.drawLinearGradient(gradient, start: start, end: end, options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
}
wash(0x392859, 0x100d20, CGPoint(x: 200, y: 1024), CGPoint(x: 700, y: 20))
ctx.setLineCap(.round)
ctx.setLineJoin(.round)
ctx.setLineWidth(106)
ctx.move(to: CGPoint(x: 232, y: 728))
ctx.addLine(to: CGPoint(x: 470, y: 518))
ctx.addLine(to: CGPoint(x: 232, y: 308))
ctx.replacePathWithStrokedPath()
ctx.saveGState()
ctx.clip()
wash(0xf1e8ff, 0xad86ff, CGPoint(x: 240, y: 770), CGPoint(x: 365, y: 270))
ctx.restoreGState()
ctx.setStrokeColor(rgb(0x77edc5))
ctx.move(to: CGPoint(x: 565, y: 308))
ctx.addLine(to: CGPoint(x: 799, y: 308))
ctx.strokePath()
let bitmap = NSBitmapImageRep(cgImage: ctx.makeImage()!)
try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
