import DynoKit
import SwiftUI

struct Qwen4BoostView: View {
    @Bindable var model: MonitorModel
    let selected: LocalModel

    var body: some View {
        let mode = model.qwen4Boost
        let embedded = mode == .mtp && model.ggufModels.contains { $0.path == selected.path && $0.hasEmbeddedMTP }
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label("Dyno Boost", systemImage: "bolt.fill").font(.headline)
                Picker("Draft method", selection: $model.qwen4Boost) {
                    ForEach(Qwen4Boost.allCases, id: \.self) { option in
                        Text(option.title).tag(option)
                    }
                }
                .labelsHidden().frame(maxWidth: 200)
            }
            if mode != .off {
                if model.launchOptions.decodeConcurrency != 1 {
                    Button("Set decode concurrency to 1 for Boost") { model.launchOptions.decodeConcurrency = 1 }
                } else if embedded || model.qwen4Drafts[mode] != nil {
                    Text(embedded ? "Uses the model’s built-in MTP head. Up to 3 draft tokens per step." :
                            "Draft file ready. Up to 3 draft tokens per step.")
                } else if let filename = mode.filename {
                    let key = Qwen4Boost.repository + "/" + filename
                    if mode == .mtp {
                        Text("Without a built-in or downloaded MTP head, Dyno runs normally with Boost off.")
                    }
                    if let progress = model.downloads[key], !progress.isFinished {
                        HStack {
                            ProgressView(value: progress.fraction).frame(maxWidth: 160)
                            Text(Format.bytes(progress.downloadedBytes))
                            Button("Cancel") { model.cancelGGUF(key) }
                        }
                    } else {
                        if let problem = model.downloads[key]?.error { Text(problem).foregroundStyle(.orange) }
                        Button("Download \(mode == .mtp ? "MTP head" : mode.title) (\(mode.downloadSize))") {
                            model.downloadBoost(filename)
                        }
                    }
                }
            }
            Text("Applies to the next Qwen4 GGUF start. Check Performance → Logs for the active method.")
                .foregroundStyle(.secondary)
        }
        .font(.caption)
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.primary.opacity(0.035), in: RoundedRectangle(cornerRadius: 9))
    }
}
