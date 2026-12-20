import SwiftUI
import Quartz

/// 右侧预览窗格：`QLPreviewView` 的 SwiftUI 包装。
///
/// 选中项变化后停留 150 ms 才真正加载预览，避免按住方向键快速移动时
/// 反复加载文件。
struct PreviewPane: View {
    let rows: [FileRow]
    @ObservedObject private var settings = AppSettings.shared
    @State private var allowedPath: String?

    var body: some View {
        VStack {
            if rows.count == 1, let row = rows.first {
                if settings.previewMaxMB > 0 && (row.size ?? 0) > UInt64(settings.previewMaxMB) * 1_000_000 && allowedPath != row.path {
                    Image(nsImage: IconCache.shared.icon(forKind: row.kind, name: row.name, path: row.path))
                        .resizable().scaledToFit().frame(width: 72, height: 72)
                    Button("仍要预览") { allowedPath = row.path }
                } else { QuickPreview(path: row.path) }
                if settings.previewShowInfo { Text(row.displayName).font(.headline).lineLimit(2) }
            } else { Text(rows.isEmpty ? "未选择项目" : "已选 \(rows.count) 项").foregroundStyle(.secondary) }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onChange(of: rows.first?.path) { _, _ in allowedPath = nil }
    }
}

private struct QuickPreview: NSViewRepresentable {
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
                view?.previewItem = URL(fileURLWithPath: path, isDirectory: false) as NSURL
            }
            workItem = item
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.15, execute: item)
        }
    }
}
