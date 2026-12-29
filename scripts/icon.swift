// 앱 아이콘을 그린다. `swift scripts/icon.swift <저장할 폴더.iconset>` 뒤에 iconutil로 묶는다.
// 지휘자 하나가 세션 셋을 이끄는 모양이고, 색은 앱의 어두운 화면과 같다.
import AppKit

let folder = CommandLine.arguments[1]
try! FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)

func color(_ hex: Int) -> CGColor {
    CGColor(srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255,
            blue: CGFloat(hex & 255) / 255, alpha: 1)
}

func draw(_ pixels: Int) -> Data {
    let c = CGContext(data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
                      space: CGColorSpace(name: CGColorSpace.sRGB)!,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    let s = CGFloat(pixels) / 1024
    c.scaleBy(x: s, y: s)
    // macOS 아이콘 격자: 1024 안의 824 둥근 사각형
    let plate = CGPath(roundedRect: CGRect(x: 100, y: 100, width: 824, height: 824),
                       cornerWidth: 186, cornerHeight: 186, transform: nil)
    c.addPath(plate)
    c.setFillColor(color(0x18191C))
    c.fillPath()
    let from = CGPoint(x: 330, y: 512)
    let ends = [CGPoint(x: 694, y: 734), CGPoint(x: 694, y: 512), CGPoint(x: 694, y: 290)]
    c.setLineWidth(30)
    c.setStrokeColor(color(0x7AA2F7))
    for end in ends {
        c.move(to: from)
        c.addCurve(to: end, control1: CGPoint(x: 520, y: from.y), control2: CGPoint(x: 500, y: end.y))
    }
    c.strokePath()
    let inks = [0x4ADE80, 0x4ADE80, 0xF5B342]
    for (end, ink) in zip(ends, inks) {
        c.setFillColor(color(ink))
        c.fillEllipse(in: CGRect(x: end.x - 62, y: end.y - 62, width: 124, height: 124))
    }
    c.setFillColor(color(0xE8E9EB))
    c.fillEllipse(in: CGRect(x: from.x - 96, y: from.y - 96, width: 192, height: 192))
    return NSBitmapImageRep(cgImage: c.makeImage()!).representation(using: .png, properties: [:])!
}

for size in [16, 32, 128, 256, 512] {
    for (scale, suffix) in [(1, ""), (2, "@2x")] {
        let file = "\(folder)/icon_\(size)x\(size)\(suffix).png"
        try! draw(size * scale).write(to: URL(fileURLWithPath: file))
    }
}
