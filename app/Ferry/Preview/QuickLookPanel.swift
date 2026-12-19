import AppKit
import Quartz

/// 空格 Quick Look 面板的控制器。
///
/// QLPreviewPanel 沿着响应链找第一个 `acceptsPreviewPanelControl:` 返回 YES 的对象；
/// 表格是第一响应者，它把这三个方法转发到这里（见 `FileListTableView`）。
@MainActor
final class QuickLookPanelController: NSObject, QLPreviewPanelDataSource, QLPreviewPanelDelegate {
    /// 当前列表控制器：提供条目数、第 N 行的路径，并接收选中行同步。
    weak var list: FileListController?

    /// 空格键：面板可见就关掉，否则从选中行打开。
    func toggle() {
        guard let panel = QLPreviewPanel.shared() else { return }
        if panel.isVisible {
            panel.orderOut(nil)
            return
        }
        guard let list, list.tableView.selectedRow >= 0 else { return }
        panel.dataSource = self
        panel.delegate = self
        panel.currentPreviewItemIndex = list.tableView.selectedRow
        panel.makeKeyAndOrderFront(nil)
    }

    func close() {
        QLPreviewPanel.shared()?.orderOut(nil)
    }

    // MARK: - QLPreviewPanelDataSource

    func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int {
        list?.previewItemCount ?? 0
    }

    func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> QLPreviewItem! {
        guard let list, let path = list.previewPath(at: index) else { return nil }
        // 面板里用上下键换项时，同步表格的选中行。
        list.selectRowForPreview(index)
        return URL(fileURLWithPath: path) as NSURL
    }
}
