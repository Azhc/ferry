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
    @State private var info: FileInfo?
    @State private var width: CGFloat = 300
    @State private var dragStart: CGFloat?

    var body: some View {
        HStack(spacing: 0) {
            Rectangle().fill(.separator).frame(width: 1)
                .contentShape(Rectangle().inset(by: -3)).onHover { inside in
                    if inside { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() }
                }
                .gesture(DragGesture().onChanged { value in
                    if dragStart == nil { dragStart = width }
                    width = min(460, max(220, (dragStart ?? width) - value.translation.width))
                }.onEnded { _ in dragStart = nil; UserDefaults.standard.set(width, forKey: "FerryPreviewWidth") })
            VStack(spacing: 12) {
                Spacer(minLength: 0)
                if rows.count == 1, let row = rows.first {
                    if settings.previewMaxMB > 0 && (row.size ?? 0) > UInt64(settings.previewMaxMB) * 1_000_000 && allowedPath != row.path {
                        Image(nsImage: IconCache.shared.icon(forKind: row.kind, name: row.name, path: row.path))
                            .resizable().scaledToFit().frame(width: 72, height: 72)
                        Text("文件超过 \(settings.previewMaxMB) MB，没有自动预览").font(.caption).foregroundStyle(.secondary)
                        Button("仍要预览") { allowedPath = row.path }
                    } else {
                        QuickPreview(path: row.path).frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                    if settings.previewShowInfo {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(row.displayName).font(.headline).lineLimit(2).truncationMode(.middle)
                            LabeledContent("种类", value: FileListController.kindLabel(row))
                            if let info {
                                LabeledContent("大小", value: info.size.map(FileListController.formatSize) ?? "—")
                                LabeledContent("创建时间", value: info.created.map { FileListController.formatDate(Int64($0.timeIntervalSince1970 * 1000)) } ?? "—")
                                LabeledContent("修改时间", value: FileListController.formatDate(row.modifiedMs))
                                if let pixels = info.pixels { LabeledContent("尺寸", value: pixels) }
                            }
                        }.font(.caption).frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 12)
                    }
                } else {
                    ContentUnavailableView {
                        Label(rows.isEmpty ? "未选择项目" : "已选 \(rows.count) 项", systemImage: rows.isEmpty ? "square.dashed" : "square.stack")
                    } description: {
                        if !rows.isEmpty, let total = totalSize { Text("共 \(FileListController.formatSize(total))") }
                    }
                }
                Spacer(minLength: 0)
            }.padding(.vertical, 12)
        }
        .frame(width: width)
        .onAppear { let saved = UserDefaults.standard.double(forKey: "FerryPreviewWidth"); if saved >= 220 { width = saved } }
        .task(id: rows.count == 1 ? rows.first?.path : nil) {
            guard let path = rows.count == 1 ? rows.first?.path : nil else { info = nil; return }
            let loaded = await Task.detached(priority: .utility) { FileInfo(path: path) }.value
            if !Task.isCancelled { info = loaded }
        }
        .onChange(of: rows.first?.path) { _, _ in allowedPath = nil }
    }

    private var totalSize: UInt64? {
        let sizes = rows.compactMap(\.size)
        return sizes.count == rows.count ? sizes.reduce(0, +) : nil
    }
}

struct FileInfo: Sendable {
    let size: UInt64?
    let created: Date?
    let pixels: String?
    init(path: String) {
        let url = URL(fileURLWithPath: path, isDirectory: false)
        let values = try? url.resourceValues(forKeys: [.fileSizeKey, .creationDateKey, .contentTypeKey])
        size = values?.fileSize.map(UInt64.init)
        created = values?.creationDate
        pixels = values?.contentType?.conforms(to: .image) == true ? Self.pixelSize(url) : nil
    }
    private static func pixelSize(_ url: URL) -> String? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = props[kCGImagePropertyPixelWidth] as? Int,
              let height = props[kCGImagePropertyPixelHeight] as? Int else { return nil }
        return "\(width) × \(height)"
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
