import AVFoundation
import Foundation
import Photos

struct ReaderFailure: LocalizedError {
    let message: String
    var errorDescription: String? { message }
    init(_ message: String) { self.message = message }
}

struct Collection: Encodable {
    let id: String
    let title: String
}

struct Resource: Encodable {
    let token: String
    let filename: String
    let role: String
    var orientation: Int32? = nil
}

struct Item: Encodable {
    let id: String
    let modified: String?
    let date: String?
    let location: [Double]?
    let caption: String?
    let title: String?
    let keywords: [String]
    let albums: [Collection]
    let resources: [Resource]
    let issue: String?
    let metadata_issue: String?
}

func writeJSON<T: Encodable>(_ value: T) throws {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys]
    try FileHandle.standardOutput.write(contentsOf: encoder.encode(value))
    try FileHandle.standardOutput.write(contentsOf: Data([10]))
}

func waitForCallback(_ signal: DispatchSemaphore, seconds: TimeInterval) -> Bool {
    let deadline = Date().addingTimeInterval(seconds)
    while signal.wait(timeout: .now()) != .success {
        if Date() >= deadline { return false }
        RunLoop.current.run(until: Date().addingTimeInterval(0.025))
    }
    return true
}

func authorized() throws {
    let status = PHPhotoLibrary.authorizationStatus(for: .readWrite)
    if status == .authorized { return }
    guard status == .notDetermined else {
        throw ReaderFailure("Full Photos access is required. Check Privacy & Security settings.")
    }
    let completed = DispatchSemaphore(value: 0)
    PHPhotoLibrary.requestAuthorization(for: .readWrite) { _ in completed.signal() }
    guard waitForCallback(completed, seconds: 120),
          PHPhotoLibrary.authorizationStatus(for: .readWrite) == .authorized else {
        throw ReaderFailure("Photos access was not granted.")
    }
}

func script(_ expression: String) throws -> NSAppleEventDescriptor {
    let code = """
    with timeout of 30 seconds
        tell application "/System/Applications/Photos.app"
        \(expression)
        end tell
    end timeout
    """
    guard let script = NSAppleScript(source: code) else { throw ReaderFailure("Invalid Photos script") }
    var error: NSDictionary?
    let result = script.executeAndReturnError(&error)
    if let error {
        throw ReaderFailure((error[NSAppleScript.errorMessage] as? String) ?? "Photos metadata lookup failed")
    }
    return result
}

func checkedID(_ id: String) throws -> String {
    guard !id.isEmpty, id.utf8.allSatisfy({
        (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0)
            || $0 == 45 || $0 == 47 || $0 == 95
    }) else {
        throw ReaderFailure("Invalid Photos item identifier")
    }
    return id
}

func strings(_ list: NSAppleEventDescriptor?) -> [String] {
    guard let list, list.numberOfItems > 0 else { return [] }
    return (1...list.numberOfItems).compactMap { list.atIndex($0)?.stringValue }
}

func selectedIDs() throws -> [String] {
    let selection = try script("get selection")
    guard selection.numberOfItems > 0 else { return [] }
    return try (1...selection.numberOfItems).map { index in
        // Photos supplies object specifiers keyed by their unique item ID.
        // Reading that key avoids a second Apple event resolving the selection.
        guard let item = selection.atIndex(index),
              let id = item.forKeyword(0x73656c64)?.stringValue else {
            throw ReaderFailure("Photos selection did not contain an explicit item identifier")
        }
        return try checkedID(id)
    }
}

func metadata(_ id: String) throws -> (String?, String?, [String]) {
    let id = try checkedID(id)
    let result = try script("""
        set targetItem to media item id "\(id)"
        return {id of targetItem, description of targetItem, name of targetItem, keywords of targetItem}
        """)
    guard result.atIndex(1)?.stringValue == id else {
        throw ReaderFailure("Photos could not identify the exact item in the open library")
    }
    return (result.atIndex(2)?.stringValue, result.atIndex(3)?.stringValue,
            strings(result.atIndex(4)).sorted())
}

func fetchOptions() -> PHFetchOptions {
    let options = PHFetchOptions()
    options.includeAssetSourceTypes = [.typeUserLibrary, .typeCloudShared, .typeiTunesSynced]
    options.includeHiddenAssets = true
    options.includeAllBurstAssets = true
    return options
}

func collections(_ result: PHFetchResult<PHAssetCollection>) -> [Collection] {
    var output: [Collection] = []
    result.enumerateObjects { collection, _, _ in
        output.append(Collection(id: collection.localIdentifier, title: collection.localizedTitle ?? "Untitled"))
    }
    return output.sorted { $0.id < $1.id }
}

func albumList() -> [Collection] {
    collections(PHAssetCollection.fetchAssetCollections(with: .album, subtype: .any, options: nil))
}

func resourceRole(_ type: PHAssetResourceType) -> String? {
    switch type {
    case .photo, .video, .audio: return "original"
    case .alternatePhoto: return "alternate-original"
    case .pairedVideo: return "paired-original"
    case .fullSizePhoto, .fullSizeVideo, .fullSizePairedVideo: return "edited"
    case .adjustmentData, .adjustmentBasePhoto, .adjustmentBaseVideo,
         .adjustmentBasePairedVideo, .photoProxy: return nil
    @unknown default: return "unsupported"
    }
}

func timestamp(_ date: Date) -> String {
    let formatter = ISO8601DateFormatter()
    formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    return formatter.string(from: date)
}

func currentFile(_ asset: PHAsset) throws -> (PHContentEditingInput, URL) {
    let options = PHContentEditingInputRequestOptions()
    options.isNetworkAccessAllowed = false
    options.canHandleAdjustmentData = { _ in false }
    let completed = DispatchSemaphore(value: 0)
    var result: PHContentEditingInput?
    let request = asset.requestContentEditingInput(with: options) { input, _ in
        result = input
        completed.signal()
    }
    guard waitForCallback(completed, seconds: 60) else {
        asset.cancelContentEditingInputRequest(request)
        throw ReaderFailure("Photos timed out reading the current rendition")
    }
    guard let result, let url = result.fullSizeImageURL ?? (result.audiovisualAsset as? AVURLAsset)?.url,
          url.isFileURL, !url.pathExtension.isEmpty else {
        throw ReaderFailure("Photos does not expose the current rendition as a local full-size file")
    }
    return (result, url)
}

func renditionName(_ source: [PHAssetResource], _ url: URL) -> String {
    let original = source.first { $0.type == .photo || $0.type == .video }?.originalFilename ?? "Photos"
    return "\((original as NSString).deletingPathExtension)-edited.\(url.pathExtension)"
}

func inspect(_ asset: PHAsset) -> Item {
    let source = PHAssetResource.assetResources(for: asset)
    var resources = source.enumerated().compactMap { index, resource -> Resource? in
        let isAAE = URL(fileURLWithPath: resource.originalFilename).pathExtension.lowercased() == "aae"
        guard let role = isAAE ? "non-media" : resourceRole(resource.type) else { return nil }
        return Resource(token: "\(resource.type.rawValue):\(index)", filename: resource.originalFilename, role: role)
    }
    var issue: String?
    if resources.contains(where: { $0.role == "unsupported" }) {
        issue = "Unrecognized Photos resource type"
    } else if !resources.contains(where: { $0.role == "original" }) {
        issue = "Original media resource unavailable"
    } else if asset.mediaSubtypes.contains(.photoLive) && !source.contains(where: { $0.type == .pairedVideo }) {
        issue = "Live Photo original motion resource unavailable"
    } else if source.contains(where: { $0.type == .adjustmentData })
        && !resources.contains(where: { $0.role == "edited" }) {
        if asset.mediaSubtypes.contains(.photoLive) {
            issue = "Edited Live Photo resources unavailable as full-size files"
        } else {
            do {
                let (input, url) = try currentFile(asset)
                resources.append(Resource(token: "current", filename: renditionName(source, url), role: "edited",
                                          orientation: asset.mediaType == .image ? input.fullSizeImageOrientation : nil))
            } catch {
                issue = error.localizedDescription
            }
        }
    }
    let albums = collections(PHAssetCollection.fetchAssetCollectionsContaining(asset, with: .album, options: nil))
    var caption: String?
    var title: String?
    var keywords = [String]()
    var metadataIssue: String?
    do {
        (caption, title, keywords) = try metadata(asset.localIdentifier)
    } catch {
        metadataIssue = error.localizedDescription
    }
    return Item(id: asset.localIdentifier, modified: asset.modificationDate.map(timestamp),
                date: asset.creationDate.map(timestamp),
                location: asset.location.map { [$0.coordinate.latitude, $0.coordinate.longitude] },
                caption: caption, title: title, keywords: keywords, albums: albums, resources: resources,
                issue: issue, metadata_issue: metadataIssue)
}

func inspectSelection(_ args: [String]) throws {
    guard let kind = args.first else { throw ReaderFailure("A Photos selection is required") }
    let result: PHFetchResult<PHAsset>
    switch kind {
    case "album":
        guard args.count == 2,
              let album = PHAssetCollection.fetchAssetCollections(withLocalIdentifiers: [args[1]], options: nil).firstObject
        else { throw ReaderFailure("Photos album not found") }
        result = PHAsset.fetchAssets(in: album, options: fetchOptions())
    case "selection", "items":
        let ids = kind == "selection" ? try selectedIDs() : Array(args.dropFirst())
        guard !ids.isEmpty else { throw ReaderFailure("No Photos items selected") }
        result = PHAsset.fetchAssets(withLocalIdentifiers: ids, options: fetchOptions())
        // Explicitly report requested IDs that the current library cannot supply.
        var found = Set<String>()
        result.enumerateObjects { asset, _, _ in found.insert(asset.localIdentifier) }
        for id in Set(ids).subtracting(found).sorted() {
            fputs("Photos item unavailable in PhotoKit: \(id)\n", stderr)
        }
        if found.isEmpty && kind == "selection" {
            throw ReaderFailure("The open Photos library and PhotoKit selection do not match")
        }
        var items = [Item]()
        result.enumerateObjects { asset, _, _ in items.append(inspect(asset)) }
        items += Set(ids).subtracting(found).map {
            Item(id: $0, modified: nil, date: nil, location: nil, caption: nil, title: nil,
                 keywords: [], albums: [], resources: [], issue: "Item unavailable in PhotoKit", metadata_issue: nil)
        }
        try writeJSON(items.sorted { $0.id < $1.id })
        return
    default: throw ReaderFailure("Invalid Photos selection")
    }
    var items = [Item]()
    result.enumerateObjects { asset, _, _ in items.append(inspect(asset)) }
    try writeJSON(items.sorted { $0.id < $1.id })
}

func readResource(_ args: [String]) throws {
    guard args.count == 4,
          let asset = PHAsset.fetchAssets(withLocalIdentifiers: [args[0]], options: fetchOptions()).firstObject
    else { throw ReaderFailure("Photos resource item unavailable") }
    guard asset.modificationDate.map(timestamp) ?? "" == args[3] else {
        throw ReaderFailure("Photos item changed since inventory")
    }
    let resources = PHAssetResource.assetResources(for: asset)
    if args[1] == "current" {
        let (input, url) = try currentFile(asset)
        try withExtendedLifetime(input) {
            guard renditionName(resources, url) == args[2] else {
                throw ReaderFailure("Photos rendition format changed")
            }
            let file = try FileHandle(forReadingFrom: url)
            defer { try? file.close() }
            while let bytes = try file.read(upToCount: 1024 * 1024), !bytes.isEmpty {
                try FileHandle.standardOutput.write(contentsOf: bytes)
            }
        }
        return
    }
    let fields = args[1].split(separator: ":")
    guard fields.count == 2, let type = Int(fields[0]), let index = Int(fields[1]),
          resources.indices.contains(index), resources[index].type.rawValue == type,
          resources[index].originalFilename == args[2]
    else { throw ReaderFailure("Photos resource changed") }
    let options = PHAssetResourceRequestOptions()
    options.isNetworkAccessAllowed = false
    let signal = DispatchSemaphore(value: 0)
    var failure: Error?
    let manager = PHAssetResourceManager.default()
    let request = manager.requestData(for: resources[index], options: options) { data in
        do {
            try FileHandle.standardOutput.write(contentsOf: data)
        } catch {
            failure = error
        }
    } completionHandler: { error in
        if let error { failure = error }
        signal.signal()
    }
    guard waitForCallback(signal, seconds: 3600) else {
        manager.cancelDataRequest(request)
        throw ReaderFailure("Photos resource request timed out")
    }
    if let failure { throw failure }
}

do {
    let args = Array(CommandLine.arguments.dropFirst())
    switch args.first {
    case "albums":
        try authorized()
        try writeJSON(albumList())
    case "inspect":
        try authorized()
        try inspectSelection(Array(args.dropFirst()))
    case "read":
        try authorized()
        try readResource(Array(args.dropFirst()))
    case "reveal":
        guard args.count == 2 else { throw ReaderFailure("Supply one Photos item identifier") }
        let id = try checkedID(args[1])
        _ = try metadata(id)
        _ = try script("""
            activate
            spotlight media item id "\(id)"
            """)
    default: throw ReaderFailure("Expected albums, inspect, read, or reveal")
    }
} catch {
    fputs("Photos reader: \(error.localizedDescription)\n", stderr)
    exit(1)
}
