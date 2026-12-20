import AppKit
import Combine

/// 完全磁盘访问权限（Full Disk Access）检测与引导。
///
/// 检测要试读受保护目录，是磁盘 IO，所以放在后台队列里做；
/// 结果回主线程更新界面（硬性规则 1、2）。
@MainActor
final class FullDiskAccess: ObservableObject {
    static let shared = FullDiskAccess()

    /// 是否已获得权限。首次检测完成前为 nil。
    @Published private(set) var granted: Bool?
    /// 用户是否选了「稍后」，选了就不再打扰。
    @Published private(set) var dismissed: Bool

    private static let dismissedKey = "FerryFullDiskAccessDismissed"
    private let queue = DispatchQueue(label: "dev.ferry.app.permission", qos: .utility)

    private init() {
        dismissed = UserDefaults.standard.bool(forKey: Self.dismissedKey)
    }

    /// 需要显示提示条时为 true。
    var needsPrompt: Bool {
        granted == false && !dismissed
    }

    /// 后台检测一次权限，结果回主线程。
    func refresh() {
        queue.async { [weak self] in
            let ok = hasFullDiskAccess()
            DispatchQueue.main.async {
                self?.granted = ok
            }
        }
    }

    /// 用户点了「稍后」。
    func dismiss() {
        dismissed = true
        UserDefaults.standard.set(true, forKey: Self.dismissedKey)
    }

    func showAgain() {
        dismissed = false
        UserDefaults.standard.removeObject(forKey: Self.dismissedKey)
        refresh()
    }

    /// 打开系统设置的「完全磁盘访问权限」页面。
    func openSettings() {
        let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        if let url {
            NSWorkspace.shared.open(url)
        }
    }
}
