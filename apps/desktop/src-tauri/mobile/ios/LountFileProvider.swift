import FileProvider
import Foundation
import UniformTypeIdentifiers

@available(iOS 16.0, *)
final class LountFileProvider: NSObject, NSFileProviderReplicatedExtension {
    private let domain: NSFileProviderDomain
    private let manager: NSFileProviderManager

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        self.manager = NSFileProviderManager(for: domain)!
        super.init()
        if let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: "group.app.lount.desktop") {
            _ = container.path.withCString { lount_set_storage_dir($0) }
            _ = lount_restore()
        }
    }

    func invalidate() {}

    private func displayName() -> String {
        Locale.preferredLanguages.first?.hasPrefix("zh") == true ? "莲匣" : "Lount"
    }

    func item(for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest, completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void) -> Progress {
        if identifier == .rootContainer {
            completionHandler(LountItem.root(filename: displayName()), nil)
            return Progress()
        }
        var raw: UnsafeMutablePointer<CChar>?
        identifier.rawValue.withCString { raw = lount_stat_json($0) }
        defer { if let raw { lount_free_string(raw) } }
        if let raw, let entry = try? JSONDecoder().decode(LountListed.self, from: Data(String(cString: raw).utf8)) {
            completionHandler(LountItem(entry: entry), nil)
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
                lount_read_to(remote, localPath)
            }
        }
        if code == 0 {
            var raw: UnsafeMutablePointer<CChar>?
            path.withCString { raw = lount_stat_json($0) }
            defer { if let raw { lount_free_string(raw) } }
            let item: LountItem
            if let raw, let entry = try? JSONDecoder().decode(LountListed.self, from: Data(String(cString: raw).utf8)) {
                item = LountItem(entry: entry)
            } else {
                item = LountItem(identifier: itemIdentifier, filename: local.lastPathComponent, isDirectory: false, size: 0, modifiedUnixMs: 0, generation: 0)
            }
            completionHandler(local, item, nil)
        } else {
            completionHandler(nil, nil, lastError(NSFileReadUnknownError))
        }
        return Progress()
    }

    func createItem(basedOn itemTemplate: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?, options: NSFileProviderCreateItemOptions, request: NSFileProviderRequest, completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        let parent = itemTemplate.parentItemIdentifier == .rootContainer ? "" : itemTemplate.parentItemIdentifier.rawValue
        let path = parent.isEmpty ? itemTemplate.filename : "\(parent)/\(itemTemplate.filename)"
        let code: Int32
        if itemTemplate.contentType == .folder {
            code = path.withCString { lount_mkdir($0) }
        } else if let url {
            code = url.path.withCString { local in
                path.withCString { remote in
                    lount_write_from(local, remote)
                }
            }
        } else {
            let empty = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            FileManager.default.createFile(atPath: empty.path, contents: Data())
            code = empty.path.withCString { local in
                path.withCString { remote in
                    lount_write_from(local, remote)
                }
            }
        }
        if code == 0 {
            completionHandler(item(forPath: path, fallbackName: itemTemplate.filename, isDirectory: itemTemplate.contentType == .folder), [], false, nil)
        } else {
            completionHandler(nil, [], false, lastError(NSFileWriteUnknownError))
        }
        return Progress()
    }

    func modifyItem(_ item: NSFileProviderItem, baseVersion: NSFileProviderItemVersion, changedFields: NSFileProviderItemFields, contents newContents: URL?, options: NSFileProviderModifyItemOptions, request: NSFileProviderRequest, completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        var path = item.itemIdentifier.rawValue
        if changedFields.contains(.filename) || changedFields.contains(.parentItemIdentifier) {
            let parent = item.parentItemIdentifier == .rootContainer ? "" : item.parentItemIdentifier.rawValue
            let dest = parent.isEmpty ? item.filename : "\(parent)/\(item.filename)"
            let renamed = path.withCString { from in
                dest.withCString { to in
                    lount_rename(from, to)
                }
            }
            if renamed != 0 {
                completionHandler(nil, [], false, lastError(NSFileWriteUnknownError))
                return Progress()
            }
            path = dest
        }
        if let newContents {
            let written = newContents.path.withCString { local in
                path.withCString { remote in
                    lount_write_from(local, remote)
                }
            }
            if written != 0 {
                completionHandler(nil, [], false, lastError(NSFileWriteUnknownError))
                return Progress()
            }
        }
        completionHandler(self.item(forPath: path, fallbackName: item.filename, isDirectory: item.contentType == .folder), [], false, nil)
        return Progress()
    }

    func deleteItem(identifier: NSFileProviderItemIdentifier, baseVersion: NSFileProviderItemVersion, options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest, completionHandler: @escaping (Error?) -> Void) -> Progress {
        let code = identifier.rawValue.withCString { lount_unlink($0) }
        completionHandler(code == 0 ? nil : lastError(NSFileWriteUnknownError))
        return Progress()
    }

    func enumerator(for containerItemIdentifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest) throws -> NSFileProviderEnumerator {
        if containerItemIdentifier == .trashContainer {
            throw NSError(domain: NSCocoaErrorDomain, code: NSFeatureUnsupportedError)
        }
        let container = containerItemIdentifier == .workingSet ? NSFileProviderItemIdentifier.rootContainer : containerItemIdentifier
        return LountEnumerator(container: container)
    }

    private func item(forPath path: String, fallbackName: String, isDirectory: Bool) -> LountItem {
        var raw: UnsafeMutablePointer<CChar>?
        path.withCString { raw = lount_stat_json($0) }
        defer { if let raw { lount_free_string(raw) } }
        if let raw, let entry = try? JSONDecoder().decode(LountListed.self, from: Data(String(cString: raw).utf8)) {
            return LountItem(entry: entry)
        }
        return LountItem(identifier: NSFileProviderItemIdentifier(path), filename: fallbackName, isDirectory: isDirectory, size: 0, modifiedUnixMs: 0, generation: 0)
    }

    private func lastError(_ fallback: Int) -> NSError {
        var raw = lount_last_error()
        defer { if let raw { lount_free_string(raw) } }
        let message = raw.map { String(cString: $0) } ?? ""
        return NSError(domain: NSCocoaErrorDomain, code: fallback, userInfo: [NSLocalizedDescriptionKey: message])
    }
}

@available(iOS 16.0, *)
final class LountEnumerator: NSObject, NSFileProviderEnumerator {
    let container: NSFileProviderItemIdentifier

    init(container: NSFileProviderItemIdentifier) {
        self.container = container
    }

    func invalidate() {}

    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        let path = container == .rootContainer ? "" : container.rawValue
        var raw: UnsafeMutablePointer<CChar>?
        path.withCString { raw = lount_list_json($0) }
        defer { if let raw { lount_free_string(raw) } }
        guard let raw else {
            observer.finishEnumerating(upTo: nil)
            return
        }
        let json = String(cString: raw)
        let items = (try? JSONDecoder().decode([LountListed].self, from: Data(json.utf8))) ?? []
        observer.didEnumerate(items.map { LountItem(entry: $0) })
        observer.finishEnumerating(upTo: nil)
    }
}

struct LountListed: Decodable {
    let name: String
    let path: String
    let isDir: Bool
    let size: UInt64
    let modifiedUnixMs: UInt64
    let generation: UInt64
}

final class LountItem: NSObject, NSFileProviderItem {
    let itemIdentifier: NSFileProviderItemIdentifier
    let filename: String
    let isDirectory: Bool
    let size: UInt64
    let modifiedUnixMs: UInt64
    let generation: UInt64

    init(entry: LountListed) {
        self.itemIdentifier = NSFileProviderItemIdentifier(entry.path)
        self.filename = entry.name
        self.isDirectory = entry.isDir
        self.size = entry.size
        self.modifiedUnixMs = entry.modifiedUnixMs
        self.generation = entry.generation
        super.init()
    }

    init(identifier: NSFileProviderItemIdentifier, filename: String, isDirectory: Bool, size: UInt64, modifiedUnixMs: UInt64, generation: UInt64) {
        self.itemIdentifier = identifier
        self.filename = filename
        self.isDirectory = isDirectory
        self.size = size
        self.modifiedUnixMs = modifiedUnixMs
        self.generation = generation
        super.init()
    }

    static func root(filename: String) -> LountItem {
        LountItem(identifier: .rootContainer, filename: filename, isDirectory: true, size: 0, modifiedUnixMs: 0, generation: 0)
    }

    var parentItemIdentifier: NSFileProviderItemIdentifier {
        if itemIdentifier == .rootContainer { return .rootContainer }
        let raw = itemIdentifier.rawValue
        guard let slash = raw.lastIndex(of: "/") else { return .rootContainer }
        let parent = String(raw[..<slash])
        return parent.isEmpty ? .rootContainer : NSFileProviderItemIdentifier(parent)
    }

    var contentType: UTType { isDirectory ? .folder : .data }
    var documentSize: NSNumber? { isDirectory ? nil : NSNumber(value: size) }
    var contentModificationDate: Date? { Date(timeIntervalSince1970: TimeInterval(modifiedUnixMs) / 1000) }
    var itemVersion: NSFileProviderItemVersion {
        let content = "\(generation)-\(size)".data(using: .utf8) ?? Data()
        let metadata = "\(filename)-\(modifiedUnixMs)-\(isDirectory)".data(using: .utf8) ?? Data()
        return NSFileProviderItemVersion(contentVersion: content, metadataVersion: metadata)
    }
    var capabilities: NSFileProviderItemCapabilities {
        if lount_writable() == 0 {
            if isDirectory {
                return [.allowsReading, .allowsContentEnumerating]
            }
            return [.allowsReading]
        }
        if isDirectory {
            return [.allowsReading, .allowsContentEnumerating, .allowsAddingSubItems, .allowsRenaming, .allowsDeleting]
        }
        return [.allowsReading, .allowsWriting, .allowsRenaming, .allowsDeleting]
    }
}

@_silgen_name("lount_set_storage_dir")
func lount_set_storage_dir(_ path: UnsafePointer<CChar>) -> Int32

@_silgen_name("lount_restore")
func lount_restore() -> Int32

@_silgen_name("lount_list_json")
func lount_list_json(_ path: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?

@_silgen_name("lount_read_to")
func lount_read_to(_ remote: UnsafePointer<CChar>, _ local: UnsafePointer<CChar>) -> Int32

@_silgen_name("lount_write_from")
func lount_write_from(_ local: UnsafePointer<CChar>, _ remote: UnsafePointer<CChar>) -> Int32

@_silgen_name("lount_stat_json")
func lount_stat_json(_ path: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?

@_silgen_name("lount_mkdir")
func lount_mkdir(_ path: UnsafePointer<CChar>) -> Int32

@_silgen_name("lount_unlink")
func lount_unlink(_ path: UnsafePointer<CChar>) -> Int32

@_silgen_name("lount_rename")
func lount_rename(_ from: UnsafePointer<CChar>, _ to: UnsafePointer<CChar>) -> Int32

@_silgen_name("lount_writable")
func lount_writable() -> Int32

@_silgen_name("lount_last_error")
func lount_last_error() -> UnsafeMutablePointer<CChar>?

@_silgen_name("lount_free_string")
func lount_free_string(_ value: UnsafeMutablePointer<CChar>?)
