import AppKit

/// 全局剪贴板：跨标签共享，并与系统剪贴板互通。
///
/// 设计文档第七节阶段 4：真正的剪切粘贴。三个要点：
/// 1. 剪贴板是应用级的，不跟着标签走（在 A 标签复制、B 标签粘贴）。
/// 2. 复制时把文件 URL 写进 `NSPasteboard.general`，Finder 里能直接粘贴。
/// 3. 从 Finder 复制过来的文件，⌘V 也能粘贴进来。
@MainActor
final class Clipboard {
    static let shared = Clipboard()

    /// 应用内的剪贴板内容（绝对路径）。
    private(set) var paths: [String] = []
    /// 为真表示下一次粘贴是移动（剪切）。
    private(set) var isCut = false

    /// 变化通知：界面据此刷新被剪切行的透明度。
    static let didChange = Notification.Name("FerryClipboardDidChange")

    private init() {}

    /// 记下要复制/剪切的路径，同时写入系统剪贴板。
    func set(_ paths: [String], cut: Bool) {
        self.paths = paths
        isCut = cut
        writeSystemPasteboard(paths)
        NotificationCenter.default.post(name: Self.didChange, object: nil)
    }

    func clear() {
        paths = []
        isCut = false
        // 系统剪贴板也要清掉：否则下次 ⌘V 会从系统剪贴板里重新拿到刚移动过的路径，
        // 把同一个文件再复制一份。
        NSPasteboard.general.clearContents()
        NotificationCenter.default.post(name: Self.didChange, object: nil)
    }

    /// 被剪切、还没粘贴的路径集合（界面用来把行画淡）。
    var cutPaths: Set<String> {
        isCut ? Set(paths) : []
    }

    /// 粘贴时要用的路径：应用内剪贴板为空时，读系统剪贴板里的文件 URL。
    func pasteboardPaths() -> [String] {
        if !paths.isEmpty {
            return paths
        }
        let urls = NSPasteboard.general.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL] ?? []
        return urls.map(\.path)
    }

    private func writeSystemPasteboard(_ paths: [String]) {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        let urls = paths.map { URL(fileURLWithPath: $0) as NSURL }
        pasteboard.writeObjects(urls)
    }
}
