import Foundation

public struct GGUFFile: Identifiable, Sendable, Decodable {
    public var id: String { rfilename }
    public let rfilename: String
    public let size: Int64?
    public var supported: Bool { rfilename.range(of: "-[0-9]{5}-of-[0-9]{5}\\.gguf$", options: .regularExpression) == nil }
}
public struct LocalGGUF: Identifiable, Sendable {
    public var id: String { path }
    public var hasEmbeddedMTP: Bool = false
    public let path: String
    public let name: String
    public let size: Int64
    public let repository: String?
}
public extension LocalGGUF {
    /// The file as a model Models can start, named by its repository when that is known.
    var asModel: LocalModel { LocalModel(path: path, name: repository.map { "\($0)/\(name)" } ?? name, sizeBytes: size, source: "GGUF") }
}
public enum GGUFModels {
    public static func files(repository: String) async throws -> [GGUFFile] {
        guard repository.range(of: "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$", options: .regularExpression) != nil else {
            throw NSError(domain: "GGUF", code: 1, userInfo: [NSLocalizedDescriptionKey: "Enter a Hugging Face repository such as Qwen/Qwen3-0.6B-GGUF."])
        }
        let url = URL(string: "https://huggingface.co/api/models/\(repository)?blobs=true")!
        let (data, response) = try await URLSession.shared.data(for: URLRequest(url: url, timeoutInterval: 30))
        guard (response as? HTTPURLResponse)?.statusCode == 200 else {
            throw NSError(domain: "GGUF", code: 2, userInfo: [NSLocalizedDescriptionKey: "Could not list this repository. Check its name and access permissions."])
        }
        struct Listing: Decodable { let siblings: [GGUFFile] }
        return try JSONDecoder().decode(Listing.self, from: data).siblings.filter { $0.rfilename.lowercased().hasSuffix(".gguf") && !Qwen4Boost.isAccessory($0.rfilename) }
            .sorted { $0.rfilename < $1.rfilename }
    }
    /// Keep split files together. Only the first shard is a launch target.
    static func shards(_ file: URL) -> [URL] {
        let name = file.lastPathComponent
        guard let range = name.range(of: #"(?i)-[0-9]{5}-of-[0-9]{5}\.gguf$"#, options: .regularExpression) else { return [file] }
        let suffix = String(name[range])
        guard suffix.hasPrefix("-00001-of-"), let count = Int(suffix.dropFirst(10).prefix(5)), (1...1024).contains(count) else { return [] }
        return (1...count).map { part in
            file.deletingLastPathComponent().appendingPathComponent(String(name[..<range.lowerBound]) + String(format: "-%05d", part) + suffix.dropFirst(6))
        }
    }

    /// llama.cpp writes the layer count as a little-endian GGUF uint32.
    static func hasEmbeddedMTP(_ header: Data) -> Bool {
        let key = Data("qwen4exp.nextn_predict_layers".utf8)
        guard let end = header.range(of: key)?.upperBound, end + 8 <= header.endIndex,
              header[end..<(end + 4)].elementsEqual([4, 0, 0, 0]) else { return false }
        return header[(end + 4)..<(end + 8)].contains { $0 != 0 }
    }

    public static func scan(roots: [String]? = nil, extraPaths: [String] = []) -> [LocalGGUF] {
        let manager = FileManager.default
        let defaults = [manager.homeDirectoryForCurrentUser.appendingPathComponent(".mlx-dyno/gguf").path] + ModelLibrary.defaultSearchPaths()
        var found: [String: LocalGGUF] = [:]
        for root in (roots ?? defaults) + extraPaths {
            guard let entries = manager.enumerator(at: URL(fileURLWithPath: root), includingPropertiesForKeys: [.isDirectoryKey], options: [.skipsHiddenFiles]) else { continue }
            for case let file as URL in entries {
                guard file.pathExtension.lowercased() == "gguf", !Qwen4Boost.isAccessory(file.lastPathComponent) else { continue }
                let resolved = file.resolvingSymlinksInPath()
                guard found[resolved.path] == nil else { continue }
                let parts = shards(file)
                guard !parts.isEmpty else { continue }
                var bytes: Int64 = 0
                var embedded = false
                let complete = parts.allSatisfy { part in
                    guard let handle = try? FileHandle(forReadingFrom: part) else { return false }
                    defer { try? handle.close() }
                    guard let data = try? handle.read(upToCount: part == file && Qwen4Boost.supports(part.path) ? 8192 : 4),
                          data.starts(with: Data("GGUF".utf8)), let size = try? handle.seekToEnd(), size > 4 else { return false }
                    bytes += Int64(size)
                    if hasEmbeddedMTP(data) { embedded = true }
                    return true
                }
                guard complete else { continue }
                var repository: String?
                var ancestor = file.deletingLastPathComponent()
                for _ in 0..<8 {
                    if let data = try? Data(contentsOf: ancestor.appendingPathComponent("model.json")),
                       let metadata = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                        repository = metadata["repository"] as? String
                        if repository != nil { break }
                    }
                    if ancestor.lastPathComponent.hasPrefix("models--") {
                        repository = String(ancestor.lastPathComponent.dropFirst(8)).replacingOccurrences(of: "--", with: "/"); break
                    }
                    if ancestor.path == "/" { break }
                    ancestor.deleteLastPathComponent()
                }
                found[resolved.path] = LocalGGUF(hasEmbeddedMTP: embedded, path: file.path, name: file.lastPathComponent, size: bytes, repository: repository)
            }
        }
        return found.values.sorted { $0.name < $1.name }
    }
}
