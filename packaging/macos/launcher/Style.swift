import AppKit
import SwiftUI

extension Color {
    static let brand = Color(red: 0x8A / 255, green: 0x4A / 255, blue: 0x68 / 255)
    static let peach = Color(red: 0xFF / 255, green: 0xD9 / 255, blue: 0xC7 / 255)
}

/// The mark of the app icon, for the menu bar.
func menuBarMark() -> NSImage {
    let image = NSImage(size: NSSize(width: 18, height: 18), flipped: true) { _ in
        guard let context = NSGraphicsContext.current?.cgContext else { return false }
        // the icon is drawn on a 120 pt canvas; the mark takes 60 × 62 of it
        context.scaleBy(x: 0.25, y: 0.25)
        context.translateBy(x: -24, y: -25)
        context.setLineCap(.round)
        context.setLineJoin(.round)
        context.setStrokeColor(.black)
        func curve(_ x: CGFloat, _ y: CGFloat, _ cx: CGFloat, _ cy: CGFloat, _ ex: CGFloat, _ ey: CGFloat) {
            context.move(to: CGPoint(x: x, y: y))
            context.addQuadCurve(to: CGPoint(x: ex, y: ey), control: CGPoint(x: cx, y: cy))
        }
        curve(30, 34, 42, 70, 60, 92)
        curve(90, 34, 78, 70, 60, 92)
        context.setLineWidth(9)
        context.strokePath()
        curve(47, 30, 53, 52, 60, 66)
        curve(73, 30, 67, 52, 60, 66)
        context.setLineWidth(5.5)
        context.strokePath()
        return true
    }
    image.isTemplate = true
    image.accessibilityDescription = "Vynkor"
    return image
}

func statusDot(_ color: NSColor) -> NSImage {
    NSImage(size: NSSize(width: 10, height: 10), flipped: false) { rect in
        color.setFill()
        NSBezierPath(ovalIn: rect.insetBy(dx: 1, dy: 1)).fill()
        return true
    }
}

struct Card<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        content
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.primary.opacity(0.08)))
    }
}

/// A rounded square with a symbol, as in System Settings.
struct Badge: View {
    let symbol: String
    var color = Color.brand

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: 15, weight: .medium))
            .foregroundStyle(.white)
            .frame(width: 30, height: 30)
            .background(color.gradient, in: RoundedRectangle(cornerRadius: 8))
            .accessibilityHidden(true)
    }
}

/// A titled window with SwiftUI content that a menu bar app can bring forward.
func makeWindow<Content: View>(_ title: String, _ content: Content) -> NSWindow {
    let hosting = NSHostingController(rootView: content)
    let window = NSWindow(contentViewController: hosting)
    window.title = title
    window.styleMask = [.titled, .closable, .fullSizeContentView]
    window.titlebarAppearsTransparent = true
    window.titleVisibility = .hidden
    window.isMovableByWindowBackground = true
    window.isReleasedWhenClosed = false
    // SwiftUI sizes the window only when it shows, too late for center()
    window.setContentSize(hosting.view.fittingSize)
    window.center()
    return window
}
