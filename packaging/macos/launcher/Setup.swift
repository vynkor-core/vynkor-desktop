import AppKit
import SwiftUI

/// How this Mac takes part, as `mac-pair-state` prints it.
enum Role: String {
    case host, paired, unpaired
}

final class SetupModel: ObservableObject {
    enum Page { case choose, connect }

    @Published var page = Page.choose
    @Published var role = Role.unpaired
    @Published var link = ""
    @Published var busy = false
    @Published var error: String?

    var connect: (String) -> Void = { _ in }
    var becomeHost: () -> Void = {}

    static func isPairingLink(_ text: String) -> Bool {
        text.utf8.count <= 32_768 && !text.contains(where: \.isNewline)
            && URL(string: text).map { $0.scheme == "vynkor" && $0.host == "pair" } == true
    }

    func submit() {
        let link = link.trimmingCharacters(in: .whitespacesAndNewlines)
        guard SetupModel.isPairingLink(link) else {
            error = tr("This is not a Vynkor pairing link. It starts with vynkor://pair.",
                       "Это не ссылка для подключения Vynkor. Она начинается с vynkor://pair.")
            return
        }
        error = nil
        connect(link)
    }
}

struct SetupView: View {
    @ObservedObject var model: SetupModel

    var body: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 0)
            header
            Group {
                switch model.page {
                case .choose: choose.transition(.opacity)
                case .connect: connect.transition(.opacity)
                }
            }
            .padding(24)
            .frame(maxWidth: 640)
            .disabled(model.busy)
            Spacer(minLength: 0)
        }
        .animation(.easeOut(duration: 0.2), value: model.page)
        .frame(minWidth: 460, maxWidth: .infinity, maxHeight: .infinity)
        .background(LinearGradient(colors: [.brand.opacity(0.22), .peach.opacity(0.12), .clear],
                                   startPoint: .top, endPoint: .center).ignoresSafeArea())
        .glassWindow()
    }

    private var header: some View {
        VStack(spacing: 10) {
            Image(nsImage: NSApp.applicationIconImage)
                .resizable()
                .frame(width: 84, height: 84)
                .accessibilityHidden(true)
            Text(model.page == .connect
                ? tr("Connect to your computer", "Подключение к компьютеру")
                : model.role == .unpaired ? tr("Welcome to Vynkor", "Добро пожаловать в Vynkor")
                : tr("How this Mac is used", "Как используется этот Mac"))
                .font(.system(size: 24, weight: .semibold))
            Text(model.page == .connect
                ? tr("The assistant runs there, this Mac talks to it.", "Ассистент работает там, этот Mac с ним общается.")
                : tr("Your assistant, on your own computers.", "Ваш ассистент на ваших компьютерах."))
                .foregroundStyle(.secondary)
        }
        .multilineTextAlignment(.center)
        .padding(.top, 12)
        .padding(.bottom, 22)
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity)
    }

    private var choose: some View {
        VStack(spacing: 12) {
            choice("laptopcomputer.and.arrow.down",
                   tr("Run on this Mac", "Запускать на этом Mac"),
                   tr("The assistant, its plugins and your data live here.",
                      "Ассистент, плагины и данные живут здесь."),
                   current: model.role == .host, action: model.becomeHost)
            choice("link",
                   tr("Connect to another computer", "Подключиться к другому компьютеру"),
                   tr("Vynkor already runs at home or on a server.",
                      "Vynkor уже работает дома или на сервере."),
                   current: model.role == .paired) { model.page = .connect }
            status
        }
    }

    private func choice(_ symbol: String, _ title: String, _ text: String, current: Bool,
                        action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Card {
                HStack(spacing: 12) {
                    Badge(symbol: symbol)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(title).font(.headline)
                        Text(text).font(.callout).foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 8)
                    if current {
                        Image(systemName: "checkmark.circle.fill").foregroundStyle(Color.brand)
                            .accessibilityLabel(tr("Current", "Сейчас"))
                    } else {
                        Image(systemName: "chevron.right").foregroundStyle(.tertiary).accessibilityHidden(true)
                    }
                }
                .contentShape(Rectangle())
            }
        }
        .buttonStyle(ChoiceStyle())
    }

    private var connect: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(tr("On that computer open Devices, add a device and copy its link.",
                    "На том компьютере откройте «Устройства», добавьте устройство и скопируйте ссылку."))
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                // the link holds a one-time ticket, so it is not shown
                SecureField("vynkor://pair?…", text: $model.link)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(model.submit)
                    .accessibilityLabel(tr("Pairing link", "Ссылка для подключения"))
                Button(tr("Paste", "Вставить")) {
                    if let text = NSPasteboard.general.string(forType: .string) { model.link = text }
                }
            }
            status
            HStack {
                Button(tr("Back", "Назад")) {
                    model.link = ""
                    model.error = nil
                    model.page = .choose
                }
                Spacer()
                Button(tr("Connect", "Подключить"), action: model.submit)
                    .keyboardShortcut(.defaultAction)
                    .buttonStyle(.borderedProminent)
                    .tint(.brand)
                    .disabled(model.link.isEmpty)
            }
        }
    }

    @ViewBuilder private var status: some View {
        if model.busy {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(tr("One moment…", "Секунду…")).foregroundStyle(.secondary)
            }
        } else if let error = model.error {
            Label(error, systemImage: "exclamationmark.triangle.fill")
                .foregroundStyle(.red)
                .font(.callout)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
