import Foundation

/// Whether the bundled runtime can load an MLX model, known before anything is started.
///
/// `build.sh` writes `model-types.json` into the app's resources: every `model_type` the bundled mlx-lm (and Dyno's
/// own architectures, such as Qwen4) loads. A development build has no such file, and then nothing is claimed.
public enum ModelSupport {
    public static let bundledTypes: Set<String>? = Bundle.main.resourceURL
        .flatMap { loadTypes(at: $0.appendingPathComponent("model-types.json").path) }

    public static func loadTypes(at path: String) -> Set<String>? {
        guard let data = FileManager.default.contents(atPath: path),
              let types = try? JSONSerialization.jsonObject(with: data) as? [String], !types.isEmpty
        else { return nil }
        return Set(types)
    }

    /// The `model_type` of the model in this folder when the runtime can't load it; nil when it can, or when unknown.
    public static func unsupportedType(at path: String, types: Set<String>? = bundledTypes) -> String? {
        guard let types,
              let data = FileManager.default.contents(atPath: (path as NSString).appendingPathComponent("config.json")),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let type = json["model_type"] as? String
        else { return nil }
        return types.contains(type) ? nil : type
    }

    /// Whether the model's MLPs are mixtures of experts (Qwen3 MoE, Qwen4, …): the Lab's MLP hooks can't read those.
    public static func isMixtureOfExperts(at path: String) -> Bool {
        guard let data = FileManager.default.contents(atPath: (path as NSString).appendingPathComponent("config.json")),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return false }
        let text = json["text_config"] as? [String: Any] ?? json
        return ["num_experts", "n_routed_experts", "num_local_experts"].contains { (text[$0] as? Int ?? 0) > 0 }
    }
}
