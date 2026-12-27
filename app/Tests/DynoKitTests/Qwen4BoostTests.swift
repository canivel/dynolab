import Foundation
import Testing
@testable import DynoKit

struct Qwen4BoostTests {
    @Test func onlyTheQwen4TargetGetsTheGGUFBadge() {
        #expect(DynoBoost.supports("Qwen4-35B-A3B-Q4_K_M-00001-of-00003.gguf"))
        #expect(Qwen4Boost.supports("unsloth/Qwen4-35B-A3B-UD-Q4_K_XL.GGUF"))
        #expect(!DynoBoost.supports("mlx-community/Qwen4-35B-A3B-4bit-text"))
        #expect(!DynoBoost.supports("Qwen4-Other-Q4.gguf"))
        #expect(!DynoBoost.supports("mtp-Qwen4-35B-A3B-Q8_0.gguf"))
        #expect(!DynoBoost.supports("dflash-Qwen4-35B-A3B-Q4_K_M.gguf"))
        #expect(!DynoBoost.supports("mmproj-Qwen4-35B-A3B.gguf"))
    }

    @Test func usesOneTargetPerCompleteShardSetAndHidesDrafts() throws {
        let root = FileManager.default.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        func scan() -> [LocalGGUF] { GGUFModels.scan(roots: [], extraPaths: [root.path]) }
        let shard = "Qwen4-35B-A3B-Q4_K_M-00001-of-00002.gguf"
        try Data("GGUFweights".utf8).write(to: root.appendingPathComponent(shard))
        try Data("GGUFweights".utf8).write(to: root.appendingPathComponent("mtp-Qwen4-35B-A3B-Q8_0.gguf"))
        #expect(scan().isEmpty)
        try Data("GGUFweights".utf8).write(to: root.appendingPathComponent("Qwen4-35B-A3B-Q4_K_M-00002-of-00002.gguf"))
        #expect(scan().map(\.name) == [shard])
        #expect(scan().first?.size == 22)
        let targets = try ModelRemoval.targets(for: root.appendingPathComponent(shard).path, roots: [root.path])
        #expect(targets.map(\.lastPathComponent) == [shard, "Qwen4-35B-A3B-Q4_K_M-00002-of-00002.gguf"])
    }

    @Test func onlyPositiveLayerCountsEnableEmbeddedMTP() {
        let key = Data("qwen4exp.nextn_predict_layers".utf8) + Data([4, 0, 0, 0])
        #expect(!GGUFModels.hasEmbeddedMTP(key))
        #expect(!GGUFModels.hasEmbeddedMTP(key + Data([0, 0, 0, 0])))
        #expect(GGUFModels.hasEmbeddedMTP(key + Data([1, 0, 0, 0])))
    }

    @Test func draftSelectionAndDownloadDiscovery() throws {
        let root = FileManager.default.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("models--unsloth--Qwen4-35B-A3B-GGUF/snapshots/rev/MTP/dflash-Qwen4-35B-A3B-Q8_0.gguf")
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("GGUFweights".utf8).write(to: file)
        let found = Qwen4Boost.drafts(hub: root.path, directory: root.path)
        let selected = try #require(found[.dflashQ8])
        #expect(found.count == 1)
        #expect(FileManager.default.contentsEqual(atPath: selected, andPath: file.path))
        #expect(Qwen4Boost.mtp.arguments(draft: nil) == ["--speculative", "auto"])
        #expect(Qwen4Boost.off.arguments(draft: nil) == ["--speculative", "off"])
        #expect(Qwen4Boost.dflashQ8.arguments(draft: found[.dflashQ8]) == ["--speculative", "dflash", "--dflash-drafter", selected])
    }
}
