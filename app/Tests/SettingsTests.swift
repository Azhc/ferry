import Foundation

// 用单独的偏好域验证旧键、持久化和重置边界。
@main struct SettingsTests {
    @MainActor static func main() {
        let name = "dev.ferry.tests.\(UUID())"
        let defaults = UserDefaults(suiteName: name)!
        defer { defaults.removePersistentDomain(forName: name) }
        for key in ["FerryIconView", "FerryShowHidden", "FerryShowPreview"] { defaults.set(true, forKey: key) }
        defaults.set(["/example"], forKey: "FerryTabPaths")
        defaults.set(360, forKey: "NSTableView Columns FerryFileList2")
        let settings = AppSettings(defaults: defaults)
        precondition(settings.iconView && settings.showHidden && settings.showPreview)
        precondition(settings.foldersFirst && settings.bareDeleteTrashes && settings.showExtensions)
        precondition(settings.sidebarFavorites.count == 5 && settings.iconSize == 64)
        settings.appearance = .dark
        settings.foldersFirst = false
        settings.sidebarFavorites = []
        let next = AppSettings(defaults: defaults)
        precondition(next.appearance == .dark && !next.foldersFirst && next.sidebarFavorites.isEmpty)
        settings.resetAll()
        precondition(settings.appearance == .system && settings.foldersFirst && !settings.showHidden)
        precondition(defaults.stringArray(forKey: "FerryTabPaths") == ["/example"])
        precondition(defaults.integer(forKey: "NSTableView Columns FerryFileList2") == 360)
        precondition(defaults.persistentDomain(forName: name)?.count == 2)
    }
}
