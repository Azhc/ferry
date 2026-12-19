import AppKit
import UniformTypeIdentifiers

/// 图标缓存：按 UTType 缓存，同一类型只向系统取一次图标。
///
/// `NSWorkspace.icon(forFile:)` 要读软件包里的资源，是磁盘访问，
/// 所以软件包图标在后台队列取，取到后回主线程；其余类型用系统缓存好的
/// `icon(for: UTType)`，不碰磁盘。
@MainActor
final class IconCache {
    static let shared = IconCache()

    private var byType: [String: NSImage] = [:]
    private var byPath: [String: NSImage] = [:]
    /// 后台图标取好后的通知。
    static let didLoadIcon = Notification.Name("FerryIconCacheDidLoadIcon")

    private var pendingPackageIcons: Set<String> = []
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
        // 先用通用图标占位，后台取到真实图标后再更新缓存。
        let placeholder = genericFileIcon
        byPath[path] = placeholder
        requestPackageIcon(path: path)
        return placeholder
    }

    /// 后台取软件包图标（要读包内资源，不能在主线程做）。
    private func requestPackageIcon(path: String) {
        guard !pendingPackageIcons.contains(path) else { return }
        pendingPackageIcons.insert(path)
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let image = NSWorkspace.shared.icon(forFile: path)
            DispatchQueue.main.async {
                guard let self else { return }
                self.pendingPackageIcons.remove(path)
                self.byPath[path] = image
                // 让可见行重画一次，换上真实图标。
                NotificationCenter.default.post(name: Self.didLoadIcon, object: nil)
            }
        }
    }
}
