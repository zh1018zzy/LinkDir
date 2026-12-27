import FileProvider
import Foundation
import UniformTypeIdentifiers

@available(iOS 16.0, *)
final class LinkDiskFileProvider: NSObject, NSFileProviderReplicatedExtension {
    private let domain: NSFileProviderDomain
    private let manager: NSFileProviderManager

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        self.manager = NSFileProviderManager(for: domain)!
        super.init()
        if let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: "group.app.linkdisk.desktop") {
            _ = container.path.withCString { linkdisk_set_storage_dir($0) }
            _ = linkdisk_restore()
        }
    }

    func invalidate() {}

    private func displayName() -> String {
        Locale.preferredLanguages.first?.hasPrefix("zh") == true ? "连盘" : "LinkDisk"
    }

    func item(for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest, completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void) -> Progress {
        if identifier == .rootContainer {
            completionHandler(LinkDiskItem(identifier: .rootContainer, filename: displayName(), isDirectory: true), nil)
            return Progress()
        }
        var raw: UnsafeMutablePointer<CChar>?
        identifier.rawValue.withCString { raw = linkdisk_stat_json($0) }
        defer { if let raw { linkdisk_free_string(raw) } }
        if let raw, let entry = try? JSONDecoder().decode(LinkDiskListed.self, from: Data(String(cString: raw).utf8)) {
            completionHandler(LinkDiskItem(identifier: identifier, filename: entry.name, isDirectory: entry.isDir), nil)
        } else {
            completionHandler(nil, NSError(domain: NSCocoaErrorDomain, code: NSFileReadNoSuchFileError))
        }
        return Progress()
    }

    func fetchContents(for itemIdentifier: NSFileProviderItemIdentifier, version: NSFileProviderItemVersion?, request: NSFileProviderRequest, completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void) -> Progress {
        let path = itemIdentifier == .rootContainer ? "" : itemIdentifier.rawValue
        let local = FileManager.default.temporaryDirectory.appendingPathComponent(path.replacingOccurrences(of: "/", with: "_"))
        let code = path.withCString { remote in
            local.path.withCString { localPath in
                linkdisk_read_to(remote, localPath)
            }
        }
        if code == 0 {
            completionHandler(local, LinkDiskItem(identifier: itemIdentifier, filename: local.lastPathComponent, isDirectory: false), nil)
        } else {
            completionHandler(nil, nil, NSError(domain: NSCocoaErrorDomain, code: NSFileReadUnknownError))
        }
        return Progress()
    }

    func createItem(basedOn itemTemplate: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?, options: NSFileProviderCreateItemOptions, request: NSFileProviderRequest, completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        let parent = itemTemplate.parentItemIdentifier == .rootContainer ? "" : itemTemplate.parentItemIdentifier.rawValue
        let path = parent.isEmpty ? itemTemplate.filename : "\(parent)/\(itemTemplate.filename)"
        if itemTemplate.contentType == .folder {
            _ = path.withCString { linkdisk_mkdir($0) }
        } else if let url {
            _ = url.path.withCString { local in
                path.withCString { remote in
                    linkdisk_write_from(local, remote)
                }
            }
        }
        completionHandler(LinkDiskItem(identifier: NSFileProviderItemIdentifier(path), filename: itemTemplate.filename, isDirectory: itemTemplate.contentType == .folder), [], false, nil)
        return Progress()
    }

    func modifyItem(_ item: NSFileProviderItem, baseVersion: NSFileProviderItemVersion, changedFields: NSFileProviderItemFields, contents newContents: URL?, options: NSFileProviderModifyItemOptions, request: NSFileProviderRequest, completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        if let newContents {
            _ = newContents.path.withCString { local in
                item.itemIdentifier.rawValue.withCString { remote in
                    linkdisk_write_from(local, remote)
                }
            }
        }
        completionHandler(item, [], false, nil)
        return Progress()
    }

    func deleteItem(identifier: NSFileProviderItemIdentifier, baseVersion: NSFileProviderItemVersion, options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest, completionHandler: @escaping (Error?) -> Void) -> Progress {
        let code = identifier.rawValue.withCString { linkdisk_unlink($0) }
        completionHandler(code == 0 ? nil : NSError(domain: NSCocoaErrorDomain, code: NSFileWriteUnknownError))
        return Progress()
    }

    func enumerator(for containerItemIdentifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest) throws -> NSFileProviderEnumerator {
        LinkDiskEnumerator(container: containerItemIdentifier)
    }
}

@available(iOS 16.0, *)
final class LinkDiskEnumerator: NSObject, NSFileProviderEnumerator {
    let container: NSFileProviderItemIdentifier

    init(container: NSFileProviderItemIdentifier) {
        self.container = container
    }

    func invalidate() {}

    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        let path = container == .rootContainer ? "" : container.rawValue
        var raw: UnsafeMutablePointer<CChar>?
        path.withCString { raw = linkdisk_list_json($0) }
        defer { if let raw { linkdisk_free_string(raw) } }
        guard let raw else {
            observer.finishEnumerating(upTo: nil)
            return
        }
        let json = String(cString: raw)
        let items = (try? JSONDecoder().decode([LinkDiskListed].self, from: Data(json.utf8))) ?? []
        observer.didEnumerate(items.map { entry in
            LinkDiskItem(
                identifier: NSFileProviderItemIdentifier(entry.path),
                filename: entry.name,
                isDirectory: entry.isDir
            )
        })
        observer.finishEnumerating(upTo: nil)
    }
}

struct LinkDiskListed: Decodable {
    let name: String
    let path: String
    let isDir: Bool
}

final class LinkDiskItem: NSObject, NSFileProviderItem {
    let itemIdentifier: NSFileProviderItemIdentifier
    let filename: String
    let isDirectory: Bool

    init(identifier: NSFileProviderItemIdentifier, filename: String, isDirectory: Bool) {
        self.itemIdentifier = identifier
        self.filename = filename
        self.isDirectory = isDirectory
        super.init()
    }

    var parentItemIdentifier: NSFileProviderItemIdentifier {
        let raw = itemIdentifier.rawValue
        guard let slash = raw.lastIndex(of: "/") else { return .rootContainer }
        let parent = String(raw[..<slash])
        return parent.isEmpty ? .rootContainer : NSFileProviderItemIdentifier(parent)
    }

    var contentType: UTType { isDirectory ? .folder : .data }
    var capabilities: NSFileProviderItemCapabilities { [.allowsReading, .allowsWriting, .allowsRenaming, .allowsDeleting] }
}

@_silgen_name("linkdisk_set_storage_dir")
func linkdisk_set_storage_dir(_ path: UnsafePointer<CChar>) -> Int32

@_silgen_name("linkdisk_restore")
func linkdisk_restore() -> Int32

@_silgen_name("linkdisk_list_json")
func linkdisk_list_json(_ path: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?

@_silgen_name("linkdisk_read_to")
func linkdisk_read_to(_ remote: UnsafePointer<CChar>, _ local: UnsafePointer<CChar>) -> Int32

@_silgen_name("linkdisk_write_from")
func linkdisk_write_from(_ local: UnsafePointer<CChar>, _ remote: UnsafePointer<CChar>) -> Int32

@_silgen_name("linkdisk_stat_json")
func linkdisk_stat_json(_ path: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?

@_silgen_name("linkdisk_mkdir")
func linkdisk_mkdir(_ path: UnsafePointer<CChar>) -> Int32

@_silgen_name("linkdisk_unlink")
func linkdisk_unlink(_ path: UnsafePointer<CChar>) -> Int32

@_silgen_name("linkdisk_free_string")
func linkdisk_free_string(_ value: UnsafeMutablePointer<CChar>?)
