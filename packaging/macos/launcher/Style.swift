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
            .glassPane()
    }
}

private let paneShape = RoundedRectangle(cornerRadius: 16, style: .continuous)

extension View {
    /// Liquid Glass from macOS 26 on, before that a material with a lit edge.
    @ViewBuilder func glassPane() -> some View {
        // the older SDKs do not know the call, whatever the system is
        #if compiler(>=6.2)
            if #available(macOS 26.0, *) {
                glassEffect(.regular, in: paneShape)
            } else {
                materialPane()
            }
        #else
            materialPane()
        #endif
    }

    private func materialPane() -> some View {
        background(.ultraThinMaterial, in: paneShape)
            .overlay(paneShape.strokeBorder(
                LinearGradient(colors: [.white.opacity(0.45), .white.opacity(0.08), .primary.opacity(0.10)],
                               startPoint: .topLeading, endPoint: .bottomTrailing)))
    }

    /// What lies behind the window shines through it. macOS makes it solid by
    /// itself when transparency is reduced in System Settings.
    func glassWindow() -> some View { background(WindowGlass().ignoresSafeArea()) }
}

private struct WindowGlass: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = .underWindowBackground
        view.blendingMode = .behindWindow
        view.state = .followsWindowActiveState
        return view
    }

    func updateNSView(_ view: NSVisualEffectView, context: Context) {}
}

/// A card to choose: under the pointer it gets a frame and a reflection runs
/// across it once.
struct ChoiceStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { ChoiceBody(configuration: configuration) }
}

private struct ChoiceBody: View {
    let configuration: ButtonStyleConfiguration
    @State private var hovering = false
    @Environment(\.isEnabled) private var enabled
    @Environment(\.accessibilityReduceMotion) private var still

    private var lit: Bool { hovering && enabled }

    var body: some View {
        configuration.label
            .overlay(reflection)
            .overlay(paneShape
                .strokeBorder(LinearGradient(colors: [.brand, .peach, .brand],
                                             startPoint: .topLeading, endPoint: .bottomTrailing), lineWidth: 2)
                .opacity(lit ? 1 : 0))
            .shadow(color: .brand.opacity(lit ? 0.28 : 0), radius: 14, y: 5)
            .scaleEffect(still ? 1 : configuration.isPressed ? 0.985 : lit ? 1.012 : 1)
            .animation(.easeOut(duration: 0.18), value: lit)
            .animation(.easeOut(duration: 0.10), value: configuration.isPressed)
            .onHover { hovering = $0 }
    }

    private var reflection: some View {
        GeometryReader { card in
            let width = card.size.width * 0.4
            LinearGradient(colors: [.clear, .white.opacity(0.28), .clear], startPoint: .leading, endPoint: .trailing)
                .frame(width: width, height: card.size.height * 2)
                .rotationEffect(.degrees(18))
                .offset(x: lit ? card.size.width + width : -2 * width, y: -card.size.height / 2)
                // it leaves without running back
                .animation(lit ? .easeOut(duration: 0.7) : nil, value: lit)
                .opacity(still ? 0 : 1)
        }
        .clipShape(paneShape)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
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
    // the content says how small the window may get, the person how large
    hosting.sizingOptions = .minSize
    let window = NSWindow(contentViewController: hosting)
    window.title = title
    window.styleMask = [.titled, .closable, .resizable, .fullSizeContentView]
    window.titlebarAppearsTransparent = true
    window.titleVisibility = .hidden
    window.isMovableByWindowBackground = true
    window.isReleasedWhenClosed = false
    window.collectionBehavior = .fullScreenNone
    // SwiftUI sizes the window only when it shows, too late for center()
    let smallest = hosting.view.fittingSize
    window.setContentSize(NSSize(width: smallest.width + 60, height: smallest.height + 20))
    window.center()
    return window
}
