import Foundation

/// 一个标签页的浏览状态：当前路径、前进后退栈、排序方式。
///
/// 只在主线程使用；Rust 回调进来自行切回主线程。
@MainActor
final class BrowserState: ObservableObject {
    @Published private(set) var currentPath: String
    @Published private(set) var history: [String] = []
    @Published private(set) var historyIndex: Int = -1

    @Published var sortColumn: FfiSortColumn = .name
    @Published var sortAscending: Bool = true

    /// 每次换目录 +1，供视图判断是否需要重建 handle。
    @Published private(set) var generation: Int = 0

    /// 剪贴板是应用级的（`Clipboard.shared`），跨标签共享，
    /// 并且与系统剪贴板互通，所以这里只做转发。
    var clipboard: [String] { Clipboard.shared.paths }
    var isCut: Bool { Clipboard.shared.isCut }

    func setClipboard(_ paths: [String], cut: Bool) {
        Clipboard.shared.set(paths, cut: cut)
    }

    func clearClipboard() {
        Clipboard.shared.clear()
    }

    /// 被剪切的路径（界面用来把行显示成半透明）。
    var cutPaths: Set<String> {
        Clipboard.shared.cutPaths
    }

    init(initialPath: String) {
        currentPath = initialPath
        push(initialPath)
    }

    var canGoBack: Bool { historyIndex > 0 }
    var canGoForward: Bool { historyIndex >= 0 && historyIndex < history.count - 1 }
    var parentPath: String? {
        let parent = (currentPath as NSString).deletingLastPathComponent
        return parent == currentPath || parent.isEmpty ? nil : parent
    }

    func go(to path: String) {
        let normalized = (path as NSString).standardizingPath
        guard normalized != currentPath else { return }
        currentPath = normalized
        if historyIndex < history.count - 1 {
            history.removeSubrange((historyIndex + 1)...)
        }
        push(normalized)
        generation += 1
    }

    func goBack() {
        guard canGoBack else { return }
        historyIndex -= 1
        currentPath = history[historyIndex]
        generation += 1
    }

    func goForward() {
        guard canGoForward else { return }
        historyIndex += 1
        currentPath = history[historyIndex]
        generation += 1
    }

    func goUp() {
        guard let parent = parentPath else { return }
        go(to: parent)
    }

    /// 双击文件夹进入。
    func enter(folder path: String) {
        go(to: path)
    }

    private func push(_ path: String) {
        if history.last != path {
            history.append(path)
        }
        historyIndex = history.count - 1
    }
}
