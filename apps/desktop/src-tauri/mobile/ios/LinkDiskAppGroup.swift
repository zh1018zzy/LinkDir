import Foundation

/// 主应用和 File Provider 共用 App Group 目录，邀请码才能被系统文件入口读到。
private var cachedGroupPath: NSString?

@_cdecl("linkdisk_ios_app_group_path")
public func linkdisk_ios_app_group_path() -> UnsafePointer<CChar>? {
    guard let url = FileManager.default.containerURL(
        forSecurityApplicationGroupIdentifier: "group.app.linkdisk.desktop"
    ) else {
        return nil
    }
    cachedGroupPath = url.path as NSString
    return cachedGroupPath?.utf8String
}
