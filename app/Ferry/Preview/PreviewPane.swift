import SwiftUI
import Quartz

/// 右侧预览窗格：`QLPreviewView` 的 SwiftUI 包装。
///
/// 选中项变化后停留 150 ms 才真正加载预览，避免按住方向键快速移动时
/// 反复加载文件。
struct PreviewPane: NSViewRepresentable {
    /// 要预览的文件路径；nil 表示没有选中项。
    let path: String?

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> QLPreviewView {
        let view = QLPreviewView(frame: .zero, style: .normal)
            ?? QLPreviewView(frame: .zero)!
        view.autostarts = true
        return view
    }

    func updateNSView(_ nsView: QLPreviewView, context: Context) {
        context.coordinator.schedule(path: path, view: nsView)
    }

    /// 150 ms 防抖：路径稳定下来才设置 previewItem。
    @MainActor
    final class Coordinator {
        private var workItem: DispatchWorkItem?
        private var currentPath: String?

        func schedule(path: String?, view: QLPreviewView) {
            guard path != currentPath else { return }
            currentPath = path
            workItem?.cancel()
            guard let path else {
                view.previewItem = nil
                return
            }
            let item = DispatchWorkItem { [weak view] in
                view?.previewItem = URL(fileURLWithPath: path) as NSURL
            }
            workItem = item
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.15, execute: item)
        }
    }
}
