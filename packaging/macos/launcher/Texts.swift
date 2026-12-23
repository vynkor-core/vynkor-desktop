import Foundation

/// The language of the app: its own setting first, then the system's.
enum Language {
    static let isRussian: Bool = {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
        let saved = support.flatMap {
            try? String(contentsOf: $0.appendingPathComponent("vynkor/language"), encoding: .utf8)
        }
        switch saved?.trimmingCharacters(in: .whitespacesAndNewlines) {
        case "ru": return true
        case "en": return false
        default: return Locale.preferredLanguages.first?.hasPrefix("ru") == true
        }
    }()

    /// Finder starts apps without LANG, and the window reads its language from it.
    static var locale: String {
        Locale.preferredLanguages.first?.hasPrefix("ru") == true ? "ru_RU.UTF-8" : "en_US.UTF-8"
    }
}

func tr(_ english: String, _ russian: String) -> String {
    Language.isRussian ? russian : english
}
