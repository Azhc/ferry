import AppKit
import UniformTypeIdentifiers

/// 图标缓存：按 UTType 缓存，同一类型只向系统取一次图标。
///
/// 只在主线程使用，且不做任何同步磁盘读取——
/// `NSWorkspace.icon(for:)` 是系统缓存好的，但要避免在行视图里调用。
@MainActor
final class IconCache {
    static let shared = IconCache()

    private var byType: [String: NSImage] = [:]
    private var byPath: [String: NSImage] = [:]
    private let folderIcon: NSImage
    private let genericFileIcon: NSImage

    private init() {
        folderIcon = NSWorkspace.shared.icon(for: .folder)
        genericFileIcon = NSWorkspace.shared.icon(for: .data)
    }

    /// 取图标。`path` 只在软件包等需要单独图标的场合使用。
    func icon(forKind kind: FfiEntryKind, name: String, path: String) -> NSImage {
        switch kind {
        case .dir:
            return folderIcon
        case .package:
            return packageIcon(path: path)
        case .symlink:
            return byType["symlink"] ?? {
                let image = NSWorkspace.shared.icon(for: .symbolicLink)
                byType["symlink"] = image
                return image
            }()
        case .file, .other:
            return fileIcon(name: name)
        }
    }

    private func fileIcon(name: String) -> NSImage {
        let ext = (name as NSString).pathExtension.lowercased()
        let key = ext.isEmpty ? "public.data" : ext
        if let cached = byType[key] { return cached }
        let type = UTType(filenameExtension: ext) ?? .data
        let image = NSWorkspace.shared.icon(for: type)
        byType[key] = image
        return image
    }

    private func packageIcon(path: String) -> NSImage {
        // .app 等软件包每个有自己的图标，按路径缓存（数量通常不多）。
        if let cached = byPath[path] { return cached }
        let image = NSWorkspace.shared.icon(forFile: path)
        byPath[path] = image
        return image
    }
}
