import Foundation
import Combine

/// 全局视图开关：显示隐藏文件、显示预览窗格。
///
/// 状态存在 UserDefaults 里，重启后保持；所有标签共享同一份。
@MainActor
final class ViewSettings: ObservableObject {
    static let shared = ViewSettings()

    private static let showHiddenKey = "FerryShowHidden"
    private static let showPreviewKey = "FerryShowPreview"
    private static let iconViewKey = "FerryIconView"

    /// 显示以点开头的隐藏文件（⌘⇧. 切换）。默认关闭，与 Finder 一致。
    @Published var showHidden: Bool {
        didSet { UserDefaults.standard.set(showHidden, forKey: Self.showHiddenKey) }
    }

    /// 右侧预览窗格（⌘⇧P 切换）。
    @Published var showPreview: Bool {
        didSet { UserDefaults.standard.set(showPreview, forKey: Self.showPreviewKey) }
    }

    /// 图标视图（否则是详细信息列表）。
    @Published var iconView: Bool {
        didSet { UserDefaults.standard.set(iconView, forKey: Self.iconViewKey) }
    }

    private init() {
        showHidden = UserDefaults.standard.bool(forKey: Self.showHiddenKey)
        showPreview = UserDefaults.standard.bool(forKey: Self.showPreviewKey)
        iconView = UserDefaults.standard.bool(forKey: Self.iconViewKey)
    }
}
