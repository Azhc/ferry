import AppKit
import Foundation

/// 当前获得焦点的文件列表控制器。
///
/// 菜单命令（⌘C / ⌘X / ⌘V / F2 / ⌘⌫）需要拿到「当前列表的选中项」，
/// 而 SwiftUI 的菜单拿不到 NSViewRepresentable 里的 coordinator，
/// 所以由 FileListController 在创建时把自己登记进来。
@MainActor
final class FileListRegistry {
    static let shared = FileListRegistry()

    private(set) weak var active: FileListController?
    weak var grid: IconGridController?

    func perform(_ action: AppSettings.FileKey) {
        if AppSettings.shared.iconView { grid?.perform(action); return }
        switch action {
        case .rename: active?.beginRename()
        case .trash: active?.performTrash()
        case .delete: active?.performDeletePermanently()
        case .open: active?.openSelection()
        }
    }

    func register(_ controller: FileListController) {
        active = controller
    }

    /// 当前选中项；没有选中时返回空数组。
    var selectedRows: [FileRow] {
        active?.selectedRows ?? []
    }

    func beginRename() {
        active?.beginRename()
    }

    /// 当前列表所在目录（右键「在终端中打开」用）。
    var currentDirectory: String? {
        active?.currentDirectory
    }
}
