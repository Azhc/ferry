import AppKit

/// 只有最近一次写入仍属于 Ferry 时，文件 URL 才能沿用剪切语义。
@MainActor
final class Clipboard {
    static let shared = Clipboard(pasteboard: .general)
    static let didChange = Notification.Name("FerryClipboardDidChange")

    private let pasteboard: NSPasteboard
    private(set) var writeChangeCount: Int?
    private(set) var paths: [String] = []
    private(set) var isCut = false
    var cutPaths: Set<String> { isCut ? Set(paths) : [] }

    init(pasteboard: NSPasteboard) {
        self.pasteboard = pasteboard
    }

    func set(_ paths: [String], cut: Bool) {
        guard !paths.isEmpty else { return }
        let urls = paths.map { NSURL(fileURLWithPath: $0, isDirectory: false) }
        let count = pasteboard.clearContents()
        guard pasteboard.writeObjects(urls), pasteboard.changeCount == count else {
            reset()
            return
        }
        writeChangeCount = count
        self.paths = paths
        isCut = cut
        NotificationCenter.default.post(name: Self.didChange, object: nil)
    }

    func discardIfChanged() {
        if let writeChangeCount, pasteboard.changeCount != writeChangeCount {
            reset()
        }
    }

    func pasteboardPaths() -> [String] {
        discardIfChanged()
        if !paths.isEmpty { return paths }
        let urls = pasteboard.readObjects(
            forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]
        ) as? [URL] ?? []
        return urls.map(\.path)
    }

    func clear() {
        if let writeChangeCount, pasteboard.changeCount == writeChangeCount {
            pasteboard.clearContents()
        }
        reset()
    }

    private func reset() {
        writeChangeCount = nil
        paths = []
        isCut = false
        NotificationCenter.default.post(name: Self.didChange, object: nil)
    }
}
