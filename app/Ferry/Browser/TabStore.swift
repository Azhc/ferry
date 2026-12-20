import Combine
import Foundation

/// 标签页集合：新建、关闭、切换、持久化。
///
/// 每个标签有自己的 `BrowserState` 与 `DirectoryLoader`，互不干扰。
@MainActor
final class TabStore: ObservableObject {
    struct Tab: Identifiable {
        let id = UUID()
        let browser: BrowserState
        let loader: DirectoryLoader
    }

    @Published private(set) var tabs: [Tab] = []
    @Published private(set) var selectedID: UUID?

    private static let pathsKey = "FerryTabPaths"
    private static let selectedKey = "FerrySelectedTab"
    /// 转发每个标签 BrowserState 的变化，标签栏标题才能跟着刷新。
    private var cancellables: [UUID: AnyCancellable] = [:]
    private var settingsSubscription: AnyCancellable?

    private var startupFolder: String {
        let settings = AppSettings.shared
        if settings.startupMode == .custom, !settings.startupPath.isEmpty { return settings.startupPath }
        return NSHomeDirectory()
    }

    init(initialPath: String, ignoreSaved: Bool = false) {
        if ignoreSaved || AppSettings.shared.startupMode != .restore {
            let tab = Tab(browser: BrowserState(initialPath: ignoreSaved ? initialPath : startupFolder), loader: DirectoryLoader())
            tabs = [tab]
            observe(tab)
            selectedID = tab.id
        } else {
            restore(fallbackPath: initialPath)
        }
        settingsSubscription = AppSettings.shared.$showHidden.combineLatest(AppSettings.shared.$foldersFirst)
            .sink { [weak self] show, first in
                self?.tabs.forEach { $0.loader.setDisplay(hidden: show, foldersFirst: first) }
        }
    }

    var selectedTab: Tab? {
        guard let selectedID else { return tabs.first }
        return tabs.first { $0.id == selectedID }
    }

    @discardableResult
    func newTab(path: String? = nil) -> Tab {
        let target: String
        switch AppSettings.shared.newTabTarget {
        case .home: target = NSHomeDirectory()
        case .startup: target = startupFolder
        case .current: target = selectedTab?.browser.currentPath ?? NSHomeDirectory()
        }
        let tab = Tab(browser: BrowserState(initialPath: path ?? target), loader: DirectoryLoader())
        tabs.append(tab)
        observe(tab)
        selectedID = tab.id
        save()
        return tab
    }

    func close(_ id: UUID) {
        guard let index = tabs.firstIndex(where: { $0.id == id }) else { return }
        // 最后一个标签不关，只把路径重置到主目录（Finder 行为）。
        if tabs.count == 1 {
            tabs[0].browser.go(to: FileManager.default.homeDirectoryForCurrentUser.path)
            save()
            return
        }
        tabs[index].loader.cancel()
        cancellables[tabs[index].id] = nil
        tabs.remove(at: index)
        if selectedID == id {
            let next = min(index, tabs.count - 1)
            selectedID = tabs[next].id
        }
        save()
    }

    /// 供标签视图关闭自己（视图里拿不到 TabStore）。
    @MainActor enum Bridge {
        static weak var store: TabStore?
    }

    /// 拖动标签排序。
    func move(_ id: UUID, before target: UUID) {
        guard id != target,
              let from = tabs.firstIndex(where: { $0.id == id }),
              let to = tabs.firstIndex(where: { $0.id == target }) else { return }
        let tab = tabs.remove(at: from)
        tabs.insert(tab, at: to > from ? to : to)
        save()
    }

    func closeCurrent() {
        guard let selectedID else { return }
        close(selectedID)
    }

    func select(_ id: UUID) {
        selectedID = id
        save()
    }

    /// ⌃Tab：切到下一个标签。
    func selectNext() {
        guard tabs.count > 1, let selectedID,
              let index = tabs.firstIndex(where: { $0.id == selectedID })
        else { return }
        select(tabs[(index + 1) % tabs.count].id)
    }

    func selectPrevious() {
        guard tabs.count > 1, let selectedID,
              let index = tabs.firstIndex(where: { $0.id == selectedID })
        else { return }
        select(tabs[(index - 1 + tabs.count) % tabs.count].id)
    }

    /// 把某个标签的路径变化转发给 TabStore，让标签栏跟着更新。
    private func observe(_ tab: Tab) {
        tab.loader.setDisplay(hidden: AppSettings.shared.showHidden, foldersFirst: AppSettings.shared.foldersFirst)
        cancellables[tab.id] = tab.browser.objectWillChange.sink { [weak self] _ in
            guard let self else { return }
            self.objectWillChange.send()
            // 路径变化也要落盘，否则重启后恢复的是标签创建时的路径。
            // objectWillChange 在改动前触发，延到下一轮主线程再读新值。
            Task { @MainActor in self.save() }
        }
    }

    // MARK: - 持久化

    private func save() {
        let defaults = UserDefaults.standard
        defaults.set(tabs.map { $0.browser.currentPath }, forKey: Self.pathsKey)
        if let selectedID, let index = tabs.firstIndex(where: { $0.id == selectedID }) {
            defaults.set(index, forKey: Self.selectedKey)
        }
    }

    private func restore(fallbackPath: String) {
        let defaults = UserDefaults.standard
        let paths = defaults.stringArray(forKey: Self.pathsKey) ?? []
        let usable = paths.filter { $0.hasPrefix("/") }
        if usable.isEmpty {
            let tab = Tab(browser: BrowserState(initialPath: fallbackPath), loader: DirectoryLoader())
            tabs = [tab]
            observe(tab)
            selectedID = tab.id
            return
        }
        tabs = usable.map {
            Tab(browser: BrowserState(initialPath: $0), loader: DirectoryLoader())
        }
        tabs.forEach(observe)
        let index = defaults.integer(forKey: Self.selectedKey)
        selectedID = tabs.indices.contains(index) ? tabs[index].id : tabs.first?.id
    }
}
