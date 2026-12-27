import Foundation

/// Which models `dyno serve` speeds up with speculative decoding ("Dyno Boost").
///
/// MLX supports dense Qwen3.5 and later Qwen3 models. GGUF supports Qwen4-35B-A3B
/// via llama.cpp. Draft files aren't standalone models.
public enum DynoBoost {
    public static func supports(_ name: String) -> Bool {
        if Qwen4Boost.supports(name) { return true }
        let range = NSRange(name.startIndex..., in: name)
        guard let match = basePattern.firstMatch(in: name, range: range) else { return false }
        let base = Range(match.range, in: name).map { String(name[$0]) } ?? ""
        if moePattern.firstMatch(in: base, range: NSRange(base.startIndex..., in: base)) != nil { return false }
        return name.range(of: "dflash", options: .caseInsensitive) == nil
            && name.range(of: "gguf", options: .caseInsensitive) == nil
    }

    /// A DFlash2 drafter on the hub for this model's base, when there is one. It is not an MLX
    /// repository, so the Discover search never lists it; `dyno serve` finds it in the
    /// Hugging Face cache once downloaded and drafts with it instead of the MTP head.
    public static func drafter(for name: String) -> Drafter? {
        guard supports(name), let base = base(of: name) else { return nil }
        return drafters.first { $0.base.caseInsensitiveCompare(base) == .orderedSame }
    }

    public struct Drafter: Sendable, Hashable {
        public var repository: String
        public var base: String
        public var sizeBytes: Int64
    }

    public static let drafters = [
        Drafter(repository: "z-lab/Qwen3.8-27B-DFlash2", base: "Qwen3.8-27B", sizeBytes: 3_850_000_000),
    ]

    /// True for a draft model's folder: it loads only next to its base model, so it is not listed as a
    /// model to serve. Decided from config.json, as `dyno launch` does: some full models carry
    /// "DFlash2" in their names.
    public static func isDraftModel(at folder: String) -> Bool {
        guard let data = FileManager.default.contents(atPath: (folder as NSString).appendingPathComponent("config.json")),
              let config = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return false }
        let architectures = config["architectures"] as? [String] ?? []
        return config["dflash_config"] != nil || architectures.contains { $0.localizedCaseInsensitiveContains("dflash") }
    }

    /// The downloaded drafter's snapshot, found the way `dflash_spec.find_drafter` does.
    public static func downloadedDrafter(_ drafter: Drafter, hub: String = hubCache) -> String? {
        let manager = FileManager.default
        let entry = (hub as NSString).appendingPathComponent("models--" + drafter.repository.replacingOccurrences(of: "/", with: "--"))
        let snapshots = (entry as NSString).appendingPathComponent("snapshots")
        let revisions = ((try? manager.contentsOfDirectory(atPath: snapshots)) ?? []).sorted()
        for revision in revisions where !revision.hasPrefix(".") {
            let path = (snapshots as NSString).appendingPathComponent(revision)
            let files = (try? manager.contentsOfDirectory(atPath: path)) ?? []
            // fileExists follows the cache link, so a blob that never finished doesn't count.
            let weights = files.filter { $0.hasSuffix(".safetensors") }
            if manager.fileExists(atPath: (path as NSString).appendingPathComponent("config.json")), !weights.isEmpty,
               weights.allSatisfy({ manager.fileExists(atPath: (path as NSString).appendingPathComponent($0)) }) {
                return path
            }
        }
        return nil
    }

    public static var hubCache: String {
        ProcessInfo.processInfo.environment["HF_HUB_CACHE"]
            ?? ProcessInfo.processInfo.environment["HF_HOME"].map { ($0 as NSString).appendingPathComponent("hub") }
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".cache/huggingface/hub").path
    }

    private static func base(of name: String) -> String? {
        let range = NSRange(name.startIndex..., in: name)
        return basePattern.firstMatch(in: name, range: range).flatMap { Range($0.range, in: name) }.map { String(name[$0]) }
    }

    private static let basePattern = try! NSRegularExpression(pattern: #"Qwen3\.\d+-\d+(?:\.\d+)?B(?:-A\d+B)?"#, options: .caseInsensitive)
    private static let moePattern = try! NSRegularExpression(pattern: #"-A\d+B$"#, options: .caseInsensitive)
}

/// Single-Mac llama.cpp settings, independent of MLX draft model preferences.
public enum Qwen4Boost: String, CaseIterable, Sendable {
    case mtp, dflashQ4, dflashQ8, off

    public static let repository = "unsloth/Qwen4-35B-A3B-GGUF"
    public static let revision = "3260a77d6f04ad2a5b227b1915b6a1d148140fad"

    public static func supports(_ name: String) -> Bool {
        let file = (name as NSString).lastPathComponent
        return file.lowercased().hasSuffix(".gguf") && !isAccessory(file)
            && file.range(of: #"(?i)\bQwen4[ _-]35B[ _-]A3B\b"#, options: .regularExpression) != nil
    }

    public static func isAccessory(_ name: String) -> Bool {
        let file = (name as NSString).lastPathComponent.lowercased()
        return ["mtp-", "dflash-", "mmproj-"].contains { file.hasPrefix($0) }
    }

    public var title: String {
        switch self {
        case .mtp: return "MTP (default)"
        case .dflashQ4: return "DFlash2 Q4"
        case .dflashQ8: return "DFlash2 Q8"
        case .off: return "Off"
        }
    }

    public var filename: String? {
        switch self {
        case .mtp: return "MTP/mtp-Qwen4-35B-A3B-Q8_0.gguf"
        case .dflashQ4: return "MTP/dflash-Qwen4-35B-A3B-Q4_K_M.gguf"
        case .dflashQ8: return "MTP/dflash-Qwen4-35B-A3B-Q8_0.gguf"
        case .off: return nil
        }
    }

    public var downloadSize: String {
        switch self {
        case .mtp: return "2 GB"
        case .dflashQ4: return "240 MB"
        case .dflashQ8: return "431 MB"
        case .off: return ""
        }
    }

    public func arguments(draft: String?) -> [String] {
        switch self {
        case .off: return ["--speculative", "off"]
        case .mtp: return ["--speculative", "auto"]
        case .dflashQ4, .dflashQ8:
            return ["--speculative", "dflash"] + (draft.map { ["--dflash-drafter", $0] } ?? [])
        }
    }

    public static func drafts(hub: String = DynoBoost.hubCache, directory: String? = nil) -> [Self: String] {
        let fm = FileManager.default
        let snapshots = URL(fileURLWithPath: hub).appendingPathComponent("models--unsloth--Qwen4-35B-A3B-GGUF/snapshots")
        let local = directory.map { URL(fileURLWithPath: $0) } ?? fm.homeDirectoryForCurrentUser.appendingPathComponent(".mlx-dyno/gguf")
        func folders(_ root: URL) -> [URL] {
            ((try? fm.contentsOfDirectory(at: root, includingPropertiesForKeys: nil, options: [.skipsHiddenFiles])) ?? [])
                .sorted { $0.path < $1.path }
        }
        let roots = [snapshots.appendingPathComponent(revision)] + folders(snapshots) + folders(local)
        var result: [Self: String] = [:]
        for mode in allCases {
            guard let name = mode.filename else { continue }
            for root in roots {
                let file = root.appendingPathComponent(name)
                guard let handle = try? FileHandle(forReadingFrom: file) else { continue }
                defer { try? handle.close() }
                if (try? handle.read(upToCount: 4)) == Data("GGUF".utf8) {
                    result[mode] = file.path
                    break
                }
            }
        }
        return result
    }
}
