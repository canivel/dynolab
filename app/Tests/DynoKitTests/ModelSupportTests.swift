import Foundation
import Testing
@testable import DynoKit

struct ModelSupportTests {
    private func model(_ config: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("support-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try Data(config.utf8).write(to: dir.appendingPathComponent("config.json"))
        return dir
    }

    @Test func aModelTypeTheRuntimeLacksIsNamed() throws {
        let types: Set<String> = ["qwen3_5", "qwen4_moe"]
        let known = try model(#"{"model_type": "qwen4_moe"}"#)
        let unknown = try model(#"{"model_type": "qwen9_moe"}"#)
        let untyped = try model("{}")
        defer { for dir in [known, unknown, untyped] { try? FileManager.default.removeItem(at: dir) } }
        #expect(ModelSupport.unsupportedType(at: known.path, types: types) == nil)
        #expect(ModelSupport.unsupportedType(at: unknown.path, types: types) == "qwen9_moe")
        #expect(ModelSupport.unsupportedType(at: untyped.path, types: types) == nil)
        // Without the list (a development build) nothing is claimed.
        #expect(ModelSupport.unsupportedType(at: unknown.path, types: nil) == nil)
    }

    @Test func mixtureOfExpertsModelsAreRecognised() throws {
        let moe = try model(#"{"model_type": "qwen4_moe", "text_config": {"num_experts": 256}}"#)
        let dense = try model(#"{"model_type": "qwen3", "num_experts": 0}"#)
        defer { for dir in [moe, dense] { try? FileManager.default.removeItem(at: dir) } }
        #expect(ModelSupport.isMixtureOfExperts(at: moe.path))
        #expect(!ModelSupport.isMixtureOfExperts(at: dense.path))
        #expect(!ModelSupport.isMixtureOfExperts(at: "/nonexistent"))
    }

    @Test func theListIsReadFromTheBundleFile() throws {
        let dir = try model("{}")
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("model-types.json")
        try Data(#"["llama", "qwen4_moe"]"#.utf8).write(to: file)
        #expect(ModelSupport.loadTypes(at: file.path) == ["llama", "qwen4_moe"])
        try Data("null".utf8).write(to: file)
        #expect(ModelSupport.loadTypes(at: file.path) == nil)
    }
}
