import AppKit
import Combine

@MainActor
final class AppSettings: ObservableObject {
    static let shared = AppSettings()
    enum FileKey { case open, rename, trash, delete }
    func fileKey(_ event: NSEvent) -> FileKey? {
        let flags = event.modifierFlags.intersection([.command, .option, .control, .shift])
        switch event.keyCode {
        case 120: return .rename
        case 36 where flags.isEmpty: return returnKeyAction == .open ? .open : .rename
        case 125 where flags == .command: return .open
        case 51, 117:
            if flags == .shift || flags == [.command, .shift] { return .delete }
            if flags == .command || (flags.isEmpty && bareDeleteTrashes) { return .trash }
            return nil
        default: return nil
        }
    }

    enum Startup: String { case restore, home, custom }
    enum NewTab: String { case current, home, startup }
    enum ReturnKey: String { case open, rename }
    enum Appearance: String { case system, light, dark }
    enum Density: String { case compact, standard, spacious }
    enum DateStyle: String { case relative, full, numeric }
    enum SizeUnit: String { case decimal, binary }
    enum FolderSizes: String { case automatic, selected, hidden }
    enum Conflict: String { case ask, keepBoth, skip }

    private let defaults: UserDefaults
    private static let values: [String: Any] = [
        "FerryStartupMode": Startup.restore.rawValue, "FerryStartupPath": "",
        "FerryNewTabTarget": NewTab.current.rawValue, "FerryReturnKeyAction": ReturnKey.open.rawValue,
        "FerryBareDeleteTrashes": true, "FerryAlwaysShowTabBar": true,
        "FerryAppearance": Appearance.system.rawValue, "FerryIconView": false,
        "FerryShowHidden": false, "FerryShowExtensions": true, "FerryFoldersFirst": true,
        "FerryRowDensity": Density.standard.rawValue, "FerryDateStyle": DateStyle.relative.rawValue,
        "FerrySizeUnit": SizeUnit.decimal.rawValue, "FerryFolderSizeMode": FolderSizes.automatic.rawValue,
        "FerryIconSize": 64, "FerryShowStatusBar": true, "FerryShowPreview": false,
        "FerryPreviewShowInfo": true, "FerryPreviewMaxMB": 500,
        "FerrySidebarFavorites": ["home", "desktop", "documents", "downloads", "applications"],
        "FerrySidebarShowVolumes": true, "FerrySidebarShowTree": true, "FerryTreeAutoReveal": true,
        "FerryConfirmTrash": false, "FerryConflictDefault": Conflict.ask.rawValue
    ]

    @Published var startupMode: Startup { didSet { defaults.set(startupMode.rawValue, forKey: "FerryStartupMode") } }
    @Published var startupPath: String { didSet { defaults.set(startupPath, forKey: "FerryStartupPath") } }
    @Published var newTabTarget: NewTab { didSet { defaults.set(newTabTarget.rawValue, forKey: "FerryNewTabTarget") } }
    @Published var returnKeyAction: ReturnKey { didSet { defaults.set(returnKeyAction.rawValue, forKey: "FerryReturnKeyAction") } }
    @Published var bareDeleteTrashes: Bool { didSet { defaults.set(bareDeleteTrashes, forKey: "FerryBareDeleteTrashes") } }
    @Published var alwaysShowTabBar: Bool { didSet { defaults.set(alwaysShowTabBar, forKey: "FerryAlwaysShowTabBar") } }
    @Published var appearance: Appearance { didSet { defaults.set(appearance.rawValue, forKey: "FerryAppearance"); if NSApp != nil { applyAppearance() } } }
    @Published var iconView: Bool { didSet { defaults.set(iconView, forKey: "FerryIconView") } }
    @Published var showHidden: Bool { didSet { defaults.set(showHidden, forKey: "FerryShowHidden") } }
    @Published var showExtensions: Bool { didSet { defaults.set(showExtensions, forKey: "FerryShowExtensions") } }
    @Published var foldersFirst: Bool { didSet { defaults.set(foldersFirst, forKey: "FerryFoldersFirst") } }
    @Published var rowDensity: Density { didSet { defaults.set(rowDensity.rawValue, forKey: "FerryRowDensity") } }
    @Published var dateStyle: DateStyle { didSet { defaults.set(dateStyle.rawValue, forKey: "FerryDateStyle") } }
    @Published var sizeUnit: SizeUnit { didSet { defaults.set(sizeUnit.rawValue, forKey: "FerrySizeUnit") } }
    @Published var folderSizeMode: FolderSizes { didSet { defaults.set(folderSizeMode.rawValue, forKey: "FerryFolderSizeMode") } }
    @Published var iconSize: Int { didSet { defaults.set(iconSize, forKey: "FerryIconSize") } }
    @Published var showStatusBar: Bool { didSet { defaults.set(showStatusBar, forKey: "FerryShowStatusBar") } }
    @Published var showPreview: Bool { didSet { defaults.set(showPreview, forKey: "FerryShowPreview") } }
    @Published var previewShowInfo: Bool { didSet { defaults.set(previewShowInfo, forKey: "FerryPreviewShowInfo") } }
    @Published var previewMaxMB: Int { didSet { defaults.set(previewMaxMB, forKey: "FerryPreviewMaxMB") } }
    @Published var sidebarFavorites: [String] { didSet { defaults.set(sidebarFavorites, forKey: "FerrySidebarFavorites") } }
    @Published var sidebarShowVolumes: Bool { didSet { defaults.set(sidebarShowVolumes, forKey: "FerrySidebarShowVolumes") } }
    @Published var sidebarShowTree: Bool { didSet { defaults.set(sidebarShowTree, forKey: "FerrySidebarShowTree") } }
    @Published var treeAutoReveal: Bool { didSet { defaults.set(treeAutoReveal, forKey: "FerryTreeAutoReveal") } }
    @Published var confirmTrash: Bool { didSet { defaults.set(confirmTrash, forKey: "FerryConfirmTrash") } }
    @Published var conflictDefault: Conflict { didSet { defaults.set(conflictDefault.rawValue, forKey: "FerryConflictDefault") } }

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        defaults.register(defaults: Self.values)
        startupMode = Startup(rawValue: defaults.string(forKey: "FerryStartupMode") ?? "") ?? .restore
        startupPath = defaults.string(forKey: "FerryStartupPath") ?? ""
        newTabTarget = NewTab(rawValue: defaults.string(forKey: "FerryNewTabTarget") ?? "") ?? .current
        returnKeyAction = ReturnKey(rawValue: defaults.string(forKey: "FerryReturnKeyAction") ?? "") ?? .open
        bareDeleteTrashes = defaults.bool(forKey: "FerryBareDeleteTrashes")
        alwaysShowTabBar = defaults.bool(forKey: "FerryAlwaysShowTabBar")
        appearance = Appearance(rawValue: defaults.string(forKey: "FerryAppearance") ?? "") ?? .system
        iconView = defaults.bool(forKey: "FerryIconView")
        showHidden = defaults.bool(forKey: "FerryShowHidden")
        showExtensions = defaults.bool(forKey: "FerryShowExtensions")
        foldersFirst = defaults.bool(forKey: "FerryFoldersFirst")
        rowDensity = Density(rawValue: defaults.string(forKey: "FerryRowDensity") ?? "") ?? .standard
        dateStyle = DateStyle(rawValue: defaults.string(forKey: "FerryDateStyle") ?? "") ?? .relative
        sizeUnit = SizeUnit(rawValue: defaults.string(forKey: "FerrySizeUnit") ?? "") ?? .decimal
        folderSizeMode = FolderSizes(rawValue: defaults.string(forKey: "FerryFolderSizeMode") ?? "") ?? .automatic
        iconSize = min(160, max(48, defaults.integer(forKey: "FerryIconSize")))
        showStatusBar = defaults.bool(forKey: "FerryShowStatusBar")
        showPreview = defaults.bool(forKey: "FerryShowPreview")
        previewShowInfo = defaults.bool(forKey: "FerryPreviewShowInfo")
        previewMaxMB = defaults.integer(forKey: "FerryPreviewMaxMB")
        sidebarFavorites = defaults.stringArray(forKey: "FerrySidebarFavorites") ?? []
        sidebarShowVolumes = defaults.bool(forKey: "FerrySidebarShowVolumes")
        sidebarShowTree = defaults.bool(forKey: "FerrySidebarShowTree")
        treeAutoReveal = defaults.bool(forKey: "FerryTreeAutoReveal")
        confirmTrash = defaults.bool(forKey: "FerryConfirmTrash")
        conflictDefault = Conflict(rawValue: defaults.string(forKey: "FerryConflictDefault") ?? "") ?? .ask
    }

    var rowHeight: CGFloat {
        switch rowDensity { case .compact: return 20; case .standard: return 24; case .spacious: return 28 }
    }

    func applyAppearance() {
        switch appearance {
        case .system: NSApp.appearance = nil
        case .light: NSApp.appearance = NSAppearance(named: .aqua)
        case .dark: NSApp.appearance = NSAppearance(named: .darkAqua)
        }
    }

    func displayName(_ name: String, directory: Bool = false) -> String {
        showExtensions || directory ? name : (name as NSString).deletingPathExtension
    }

    func resetAll() {
        for key in Self.values.keys { defaults.removeObject(forKey: key) }
        let original = AppSettings(defaults: defaults)
        startupMode = original.startupMode
        startupPath = original.startupPath
        newTabTarget = original.newTabTarget
        returnKeyAction = original.returnKeyAction
        bareDeleteTrashes = original.bareDeleteTrashes
        alwaysShowTabBar = original.alwaysShowTabBar
        appearance = original.appearance
        iconView = original.iconView
        showHidden = original.showHidden
        showExtensions = original.showExtensions
        foldersFirst = original.foldersFirst
        rowDensity = original.rowDensity
        dateStyle = original.dateStyle
        sizeUnit = original.sizeUnit
        folderSizeMode = original.folderSizeMode
        iconSize = original.iconSize
        showStatusBar = original.showStatusBar
        showPreview = original.showPreview
        previewShowInfo = original.previewShowInfo
        previewMaxMB = original.previewMaxMB
        sidebarFavorites = original.sidebarFavorites
        sidebarShowVolumes = original.sidebarShowVolumes
        sidebarShowTree = original.sidebarShowTree
        treeAutoReveal = original.treeAutoReveal
        confirmTrash = original.confirmTrash
        conflictDefault = original.conflictDefault
        for key in Self.values.keys { defaults.removeObject(forKey: key) }
    }
}
