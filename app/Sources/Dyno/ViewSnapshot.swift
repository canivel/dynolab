import AppKit
import DynoKit
import SwiftUI

/// `Dyno.app/Contents/MacOS/Dyno --snapshot <directory>`
///
/// Renders the app's own views to PNG. This hosts them in a real, offscreen
/// `NSWindow` and asks the view hierarchy to draw itself, rather than using
/// `ImageRenderer`: SwiftUI's renderer cannot draw AppKit-backed controls —
/// segmented pickers and buttons come out blank or as placeholder blocks — and
/// the whole point here is to see what the controls actually look like.
///
/// Nothing is captured from the screen, so no Screen Recording permission is
/// involved.
@MainActor
enum ViewSnapshot {
    static func run(arguments: [String]) -> Int32 {
        let paths = arguments.filter { !$0.hasPrefix("--") }
        let directory = paths.first ?? FileManager.default.currentDirectoryPath
        try? FileManager.default.createDirectory(
            atPath: directory, withIntermediateDirectories: true
        )

        // Drawing needs a real app context even though nothing is shown.
        NSApplication.shared.setActivationPolicy(.accessory)

        let model = MonitorModel()
        // Snapshots can target a Lab service other than the one a running app owns.
        if let value = ProcessInfo.processInfo.environment["DYNO_LAB_PORT"], let port = UInt16(value) { model.researchLab.port = port }
        waitForData(model)
        model.selectRunningModelForSnapshot()
        let publication = arguments.contains("--public")
        if let rawPort = ProcessInfo.processInfo.environment["DYNO_POOL_CAPTURE_PORT"], let port = UInt16(rawPort) {
            var finished = false
            var captureFailure: String?
            Task {
                do {
                    let caps = try await model.researchLab.servingRequest(port: port, path: "capabilities")
                    guard let resident = caps["model"] as? String else { throw NSError(domain: "Snapshot", code: 1) }
                    await model.researchLab.captureServing(port: port, model: resident, parameters: [
                        "prompt": "The capital of France is", "layers": [4, 24], "max_input_tokens": 256
                    ])
                    if model.researchLab.servingResult["status"] as? String != "completed" {
                        captureFailure = ResearchLab.pretty(model.researchLab.servingResult)
                    }
                } catch { captureFailure = error.localizedDescription }
                finished = true
            }
            let deadline = Date().addingTimeInterval(80)
            while !finished && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.1)) }
            guard finished, captureFailure == nil else {
                print(captureFailure ?? "Pool capture timed out")
                return 1
            }
            try? ResearchLab.pretty(model.researchLab.servingResult).write(
                toFile: directory + "/pool-capture.json", atomically: true, encoding: .utf8)
        } else if let fixture = ProcessInfo.processInfo.environment["DYNO_LAB_RESULT_FIXTURE"],
           let data = try? Data(contentsOf: URL(fileURLWithPath: fixture)),
           let job = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            model.researchLab.servingResult = job
            model.researchLab.job = job
            model.researchLab.journal.selected = nil
        } else if arguments.contains("--lab-only") {
            if let value = ProcessInfo.processInfo.environment["DYNO_LAB_PORT"], let port = UInt16(value) { model.researchLab.port = port }
            Task {
                await model.researchLab.start(); await model.researchLab.refresh()
                model.researchLab.selected = model.researchLab.jobs.first(where: { $0["status"] as? String == "completed" && (ProcessInfo.processInfo.environment["DYNO_LAB_OPERATION"] == nil || $0["operation"] as? String == ProcessInfo.processInfo.environment["DYNO_LAB_OPERATION"]) })?["id"] as? String
                await model.researchLab.refresh()
            }
            RunLoop.main.run(until: Date().addingTimeInterval(1.0))
        }

        // Built lazily: constructing every view up front would run each one's
        // initialiser before the first capture.
        var targets: [(String, () -> AnyView, CGSize)] = [
            ("chat", { AnyView(MainWindow(model: model, chat: true)) },
             CGSize(width: 980, height: 620)),
            ("window-run", { AnyView(MainWindow(model: model, initialTab: .run)) },
             CGSize(width: 980, height: 620)),
            ("window-router", { AnyView(MainWindow(model: model, initialTab: .router)) },
             CGSize(width: 980, height: 760)),
            ("window-network", {
                model.shareRouterOnNetwork = true
                return AnyView(MainWindow(model: model, initialTab: .router))
            }, CGSize(width: 980, height: 620)),
            ("window-agents", { AnyView(MainWindow(model: model, initialTab: .agents)) },
             CGSize(width: 1300, height: 900)),
            ("window-lab", { AnyView(MainWindow(model: model, initialTab: .lab)) },
             CGSize(width: 1200, height: 850)),
            ("window-execution", { AnyView(MainWindow(model: model, initialTab: .execution)) },
             CGSize(width: 1100, height: 760)),
            ("window-inspect", {
                model.researchLab.tokenAnalysis = true
                return AnyView(MainWindow(model: model, initialTab: .lab))
            },
             CGSize(width: 1100, height: 1050)),
            ("window-observe", { AnyView(MainWindow(model: model, initialTab: .observe)) },
             CGSize(width: 980, height: 960)),
            ("window-discover", { AnyView(MainWindow(model: model, initialTab: .discover)) },
             CGSize(width: 980, height: 620)),
            ("menu-panel", { AnyView(DashboardPanel(model: model)) },
             CGSize(width: 320, height: 240)),
        ]

        if arguments.contains("--downloaded-mlx") {
            model.catalogFormat = .mlx
            model.rescanModels()
            RunLoop.main.run(until: Date().addingTimeInterval(4))
            targets = [("downloaded-mlx", { AnyView(DiscoverView(model: model, library: true).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1000, height: 1100))]
        }
        if arguments.contains("--logs-only") {
            RunLoop.main.run(until: Date().addingTimeInterval(1))
            targets = [("performance-logs", { AnyView(ServerLogsView().background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1100, height: 700))]
        }
        if arguments.contains("--draft-search-only") {
            model.catalogFormat = .mlx
            model.searchCatalog("dflash")
            model.rescanModels()
            RunLoop.main.run(until: Date().addingTimeInterval(4))
            targets = [("discover-draft-search", { AnyView(DiscoverView(model: model).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1100, height: 520))]
        }
        if arguments.contains("--suggested-only") {
            model.catalogFormat = .mlx
            model.searchCatalog("")
            model.rescanModels()
            RunLoop.main.run(until: Date().addingTimeInterval(4))
            if let qwen = model.localModels.first(where: { DynoBoost.drafter(for: $0.name) != nil }) { model.selectedModel = qwen }
            targets = [("discover-suggested", { AnyView(DiscoverView(model: model).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1100, height: 760)),
                       ("window-drafter", { AnyView(MainWindow(model: model, initialTab: .run)) }, CGSize(width: 1100, height: 820))]
        }
        if arguments.contains("--discover-only") {
            model.catalogFormat = .gguf
            model.searchCatalog("Qwen3-0.6B")
            RunLoop.main.run(until: Date().addingTimeInterval(2))
            targets = [
                ("discover-gguf", { AnyView(DiscoverView(model: model)) }, CGSize(width: 1100, height: 740)),
                ("downloaded-gguf", { AnyView(DiscoverView(model: model, library: true)) }, CGSize(width: 1100, height: 500))
            ]
        }
        if arguments.contains("--qwen4-boost") {
            guard let file = model.ggufModels.first(where: { Qwen4Boost.supports($0.name) }) else {
                print("No Qwen4-35B-A3B GGUF found")
                return 1
            }
            model.selectedModel = file.asModel
            targets = [("qwen4-boost", { AnyView(MainWindow(model: model, initialTab: .run, modelFormat: "GGUF")) }, CGSize(width: 1200, height: 900))]
        }
        if arguments.contains("--gguf-only") {
            targets = [("window-gguf", { AnyView(MainWindow(model: model, initialTab: .run, modelFormat: "GGUF")) }, CGSize(width: 1100, height: 820))]
        }
        if arguments.contains("--pools-only") {
            if let path = ProcessInfo.processInfo.environment["DYNO_POOL_LOG_FIXTURE"],
               let log = try? String(contentsOfFile: path, encoding: .utf8) {
                let session = PoolSession()
                session.nearby.refresh()
                for line in log.components(separatedBy: "\n") { session.telemetry.consume(line) }
                session.telemetry.phase = "Recorded session"
                session.telemetry.ready = false; session.telemetry.active = false
                session.telemetry.measuredAt = nil
                targets = [("pool-recorded", { AnyView(PoolDashboard(session: session, model: model, recorded: true, presentation: true)) }, CGSize(width: 1100, height: 1050))]
            } else {
                targets = [("window-pools", { AnyView(MainWindow(model: model, initialTab: .pools)) }, CGSize(width: 1100, height: 820))]
            }
        }
        if arguments.contains("--notebooks-only") {
            var checked = false
            Task { await model.researchLab.runtime.refresh(model.snapshot.models); checked = true }
            let deadline = Date().addingTimeInterval(5)
            while !checked && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.1)) }

            targets = [("research-notebooks", { AnyView(MainWindow(model: model, initialTab: .lab)) }, CGSize(width: 1300, height: 1100))]
        }
        if arguments.contains("--runtime-only") {
            targets = [("runtime-overview", { AnyView(RuntimeOverview(model: model, pool: PoolSession()).panel) }, CGSize(width: 460, height: 640))]
        }
        if arguments.contains("--monitor-only"), let sourceID = ProcessInfo.processInfo.environment["DYNO_STUDY_ID"] {
            targets = [("monitor-evaluation", { AnyView(MonitorEvaluationView(model: model, sourceID: sourceID, initialEvaluationID: ProcessInfo.processInfo.environment["DYNO_MONITOR_ID"])) }, CGSize(width: 1300, height: 1100))]
        }
        if arguments.contains("--reports-only") {
            targets = [("research-report", { AnyView(ResearchReportsView(model: model, initialReportID: ProcessInfo.processInfo.environment["DYNO_REPORT_ID"])) }, CGSize(width: 1300, height: 1050))]
        }
        if arguments.contains("--agents-only") {
            let episode = ProcessInfo.processInfo.environment["DYNO_EPISODE_KEY"]
            targets = [("window-agents", { AnyView(MainWindow(model: model, initialTab: .agents)) }, CGSize(width: 1400, height: 900))]
            if let episode { targets = [("agents-episode", { AnyView(AgentsView(model: model, initialEpisode: episode, initialTripwiresOnly: ProcessInfo.processInfo.environment["DYNO_ONLY_TRIPWIRES"] == "1").frame(maxWidth: .infinity, maxHeight: .infinity).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1400, height: 900))] }
        }
        if arguments.contains("--task-editor-only"), let path = ProcessInfo.processInfo.environment["DYNO_TASK_TEMPLATE"],
           let data = try? Data(contentsOf: URL(fileURLWithPath: path)), let detail = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            let section = ProcessInfo.processInfo.environment["DYNO_EDITOR_SECTION"]
            targets = [("task-editor", { AnyView(TaskEditorView(lab: model.researchLab, harnessDir: "", existingID: nil, template: detail, initialSection: section, onSaved: {})) }, CGSize(width: 1400, height: 900))]
        }
        if arguments.contains("--env-payload-only") {
            // Prints exactly what the editor saves for its starter environment, for end-to-end checks.
            var draft = EnvDraft.starter(); draft.id = "starter-check"
            if let (spec, files) = try? draft.payload(), let data = try? JSONSerialization.data(withJSONObject: ["spec": spec, "files": files], options: [.sortedKeys]) {
                print(String(decoding: data, as: UTF8.self))
            }
            return 0
        }
        if arguments.contains("--env-editor-only") {
            targets = [("environment-editor", { AnyView(EnvironmentEditorView(lab: model.researchLab, harnessDir: "", existingID: nil, template: nil, onSaved: { _ in }, initialSection: ProcessInfo.processInfo.environment["DYNO_EDITOR_SECTION"])) }, CGSize(width: Double(ProcessInfo.processInfo.environment["DYNO_SNAP_W"] ?? "1200") ?? 1200, height: Double(ProcessInfo.processInfo.environment["DYNO_SNAP_H"] ?? "800") ?? 800))]
        }
        if arguments.contains("--environments-only"), let dir = ProcessInfo.processInfo.environment["DYNO_HARNESS_DIR"] {
            targets = [("agents-environments", { AnyView(EnvironmentsView(model: model, harnessDir: dir, tasks: [["id": "t4_quarterly_report", "environment": ["template": "segmented-office"]]], onRunStarted: { _ in }, onError: { print("error:", $0) }, initialSelection: ProcessInfo.processInfo.environment["DYNO_ENV_SELECT"]).frame(maxWidth: .infinity, maxHeight: .infinity).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1400, height: 900))]
        }
        if arguments.contains("--thread-only"), let key = ProcessInfo.processInfo.environment["DYNO_EPISODE_KEY"] {
            targets = [("agents-thread", { AnyView(ConversationThread(lab: model.researchLab, key: key, onError: { print("error:", $0) }, onBack: {}).frame(maxWidth: .infinity, maxHeight: .infinity).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1400, height: 900))]
        }
        if arguments.contains("--sandbox-setup-only") {
            // The first-run sheet against the Lab service at DYNO_LAB_PORT; DYNO_SNAPSHOT_SETTLE lets it finish looking.
            targets = [("sandbox-setup", { AnyView(SandboxSetupView(lab: model.researchLab, onClose: { _ in }).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 600, height: 560))]
        }
        if arguments.contains("--evaluators-only") {
            targets = [("evaluate-evaluators", { AnyView(ScrollView { EvaluatorsPane(model: model, onError: { print("error:", $0) }).padding(20) }.frame(maxWidth: .infinity, maxHeight: .infinity).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1100, height: 1000))]
        }
        if arguments.contains("--conversations-only") {
            targets = [("agents-conversations", { AnyView(ConversationsView(lab: model.researchLab, onError: { print("error:", $0) }).frame(maxWidth: .infinity, maxHeight: .infinity).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 1400, height: 900))]
        }
        if arguments.contains("--evaluate-only") {
            targets = [("window-evaluate", { AnyView(MainWindow(model: model, initialTab: .evaluate)) }, CGSize(width: 1400, height: 900))]
        }
        if arguments.contains("--assistant-only") {
            // The assistant beside Agents, showing DYNO_ASSISTANT_ID from the Lab service at DYNO_LAB_PORT.
            model.assistant.remember = false
            model.assistant.attach(model.researchLab, conversation: ProcessInfo.processInfo.environment["DYNO_ASSISTANT_ID"])
            RunLoop.main.run(until: Date().addingTimeInterval(1.5))
            targets = [("window-assistant", { AnyView(MainWindow(model: model, initialTab: .agents)) }, CGSize(width: 1500, height: 950)),
                       ("assistant-panel", { AnyView(AssistantPanel(model: model, onMinimize: {}, onPlainChat: {}).frame(width: 420)) }, CGSize(width: 420, height: 950)),
                       ("assistant-rail", { AnyView(AssistantRail(model: model, onOpen: {}).frame(height: 400)) }, CGSize(width: 46, height: 400))]
        }
        if arguments.contains("--connectors-only") {
            // Settings → Connectors and the editor, against the Lab service at DYNO_LAB_PORT.
            UserDefaults.standard.set("connectors", forKey: "settingsTab")
            var draft = Draft()
            draft.name = "GitHub"; draft.transport = "http"; draft.url = "https://api.githubcopilot.com/mcp/"
            draft.headers = [Draft.Pair(key: "Authorization", saved: true)]
            targets = [("settings-connectors", { AnyView(ConnectorsSettings().frame(width: 600, height: 760).background(DynoBrand.background)) }, CGSize(width: 600, height: 760)),
                       ("connector-editor", { AnyView(ConnectorEditor(draft: draft) { _ in }) }, CGSize(width: 540, height: 560))]
        }
        if arguments.contains("--context-sizes") {
            targets = [("context-sizes", { AnyView(VStack(spacing: 20) {
                ContextSizes(session: model.assistant, modelName: "Qwen3-8B-4bit", modelMax: 40960, choices: [16384, 32768, 40960, 65536, 131072, 262144]) {}
                ContextSizes(session: model.assistant, modelName: "Qwen3.8-27B-MLX-4bit", modelMax: 262144, choices: [16384, 32768, 65536, 131072, 262144]) {}
            }.background(DynoBrand.background).dynoTheme()) }, CGSize(width: 290, height: 760))]
        }
        if arguments.contains("--assistant-switch"), let full = ProcessInfo.processInfo.environment["DYNO_ASSISTANT_ID"],
           let empty = ProcessInfo.processInfo.environment["DYNO_ASSISTANT_EMPTY"] {
            // The crash in 0.6.6: draw a conversation with a plan and messages, then switch to an empty one and draw again.
            model.assistant.remember = false
            model.assistant.attach(model.researchLab, conversation: full)
            RunLoop.main.run(until: Date().addingTimeInterval(1.5))
            // Switch while the panel is on screen, as the title menu does.
            targets = [("assistant-switch", { AnyView(AssistantPanel(model: model, onMinimize: {}, onPlainChat: {}).frame(width: 420)
                .task { try? await Task.sleep(for: .milliseconds(700)); await model.assistant.open(empty)
                        try? await Task.sleep(for: .milliseconds(500)); await model.assistant.newConversation() }) }, CGSize(width: 420, height: 900))]
        }
        if arguments.contains("--window") {
            // Any tab, as the settings of the snapshot's own bundle id leave it (sub-page, selected test), optionally
            // with an assistant conversation beside it: DYNO_TAB (a tab name), DYNO_WIDTH, DYNO_HEIGHT, DYNO_ASSISTANT_ID.
            let env = ProcessInfo.processInfo.environment
            let tab = MainWindow.Tab.allCases.first { $0.rawValue.lowercased() == (env["DYNO_TAB"] ?? "agents").lowercased() } ?? .agents
            if let id = env["DYNO_ASSISTANT_ID"] {
                model.assistant.remember = false
                model.assistant.attach(model.researchLab, conversation: id)
                RunLoop.main.run(until: Date().addingTimeInterval(1.5))
            }
            let size = CGSize(width: Double(env["DYNO_WIDTH"] ?? "") ?? 1500, height: Double(env["DYNO_HEIGHT"] ?? "") ?? 950)
            targets = [("window-\(tab.rawValue.lowercased())", { AnyView(MainWindow(model: model, initialTab: tab)) }, size)]
        }
        if arguments.contains("--assistant-setup"), let path = ProcessInfo.processInfo.environment["DYNO_SPEC_FILE"],
           let data = try? Data(contentsOf: URL(fileURLWithPath: path)), let spec = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            // What "show in Dyno" does with a setup the assistant proposed (run with a separate bundle id: it saves the draft).
            targets = [("assistant-setup", { () -> AnyView in
                AssistantActions.show(spec, model: model)
                return AnyView(MainWindow(model: model, initialTab: .agents))
            }, CGSize(width: Double(ProcessInfo.processInfo.environment["DYNO_WIDTH"] ?? "") ?? 1500, height: Double(ProcessInfo.processInfo.environment["DYNO_HEIGHT"] ?? "") ?? 950))]
        }
        if arguments.contains("--agent-only") {
            targets = [("simulated-agent", { AnyView(AgentTasksView(model: model, initialID: ProcessInfo.processInfo.environment["DYNO_AGENT_ID"])) }, CGSize(width: 1300, height: 1050))]
        }
        if arguments.contains("--study-summary-only"),
           let path = ProcessInfo.processInfo.environment["DYNO_SUMMARY_FILE"],
           let data = try? Data(contentsOf: URL(fileURLWithPath: path)),
           let summary = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            targets = [("study-results", { AnyView(StudyResultsOverview(summary: summary, review: {}).padding(24).frame(width: 900).background(DynoBrand.background).dynoTheme()) }, CGSize(width: 900, height: 780))]
        }
        if arguments.contains("--new-study-only") {
            targets = [("new-study-form", { AnyView(NewResearchStudyForm(title: .constant(""), question: .constant(""), hypothesis: .constant(""), cancel: {}, create: {})) }, CGSize(width: 700, height: 700))]
        }
        if arguments.contains("--controlled-only") {
            targets = [("controlled-study", { AnyView(ControlledStudiesView(model: model, initialStudyID: ProcessInfo.processInfo.environment["DYNO_STUDY_ID"], initialEditorStep: Int(ProcessInfo.processInfo.environment["DYNO_STUDY_STEP"] ?? "0") ?? 0)) }, CGSize(width: 1300, height: 1000))]
        }
        if arguments.contains("--community-only") {
            let journal = model.researchLab.journal
            targets = [("study-import", { AnyView(StudyImportView(journal: journal)) }, CGSize(width: 660, height: 530))]
            if let study = journal.studies.first(where: { $0.id == journal.selected }) {
                targets.append(("study-sharing", { AnyView(StudySharingView(journal: journal, study: study)) }, CGSize(width: 740, height: 650)))
            }
        }
        if arguments.contains("--neurons-only") {
            // The Neurons workspace against the Lab service at DYNO_LAB_PORT: an empty view, then each job in
            // DYNO_NEURON_JOBS (comma-separated ids). DYNO_NEURON_UNIT opens a neuron index in an atlas,
            // DYNO_NEURON_LABELS shows an auto-interp job's labels, DYNO_NEURON_POLES picks the pole view.
            let env = ProcessInfo.processInfo.environment
            let neurons = model.researchLab.neurons
            func spin(_ seconds: Double, until done: () -> Bool) {
                let deadline = Date().addingTimeInterval(seconds)
                while !done() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.1)) }
            }
            var ready = false
            Task { model.researchLab.connected = true; await neurons.refresh(); ready = true }
            spin(20) { ready }
            let size = CGSize(width: Double(env["DYNO_WIDTH"] ?? "") ?? 1300, height: Double(env["DYNO_HEIGHT"] ?? "") ?? 900)
            func view() -> AnyView { AnyView(NeuronsView(model: model).frame(maxWidth: .infinity, maxHeight: .infinity).background(DynoBrand.background).dynoTheme()) }
            targets = [("neurons-start", { neurons.selected = nil; neurons.job = [:]; return view() }, size)]
            for (n, id) in (env["DYNO_NEURON_JOBS"] ?? "").split(separator: ",").map(String.init).enumerated() {
                targets.append(("neurons-\(n + 1)", {
                    neurons.selected = id; neurons.job = neurons.details[id] ?? [:]
                    if neurons.job.isEmpty {
                        var fetched = false
                        Task { await neurons.refresh(); fetched = true }
                        spin(10) { fetched }
                    }
                    neurons.openBrowserIfAtlas()
                    if let browser = neurons.browser, browser.jobID == id {
                        if let unit = env["DYNO_NEURON_UNIT"].flatMap(Int.init) { browser.pendingReveal = (browser.layer, "neuron", unit) }
                        spin(20) { browser.index != nil && browser.page != nil && !browser.loading }
                        if let labels = env["DYNO_NEURON_LABELS"] {
                            var done = false
                            Task { await browser.loadLabels(labels); done = true }
                            spin(10) { done }
                        }
                    }
                    return view()
                }, size))
            }
            // DYNO_NEURON_FORMS="capture:<job id>,autointerp:<job id>,…": the job form for each operation, filled as
            // DYNO_NEURON_DRAFT (JSON of NeuronDraft field names) says, beside that job's result.
            let fill = (env["DYNO_NEURON_DRAFT"]?.data(using: .utf8)).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: [String: Any]] } ?? [:]
            for item in (env["DYNO_NEURON_FORMS"] ?? "").split(separator: ",").map(String.init) {
                let parts = item.split(separator: ":", maxSplits: 1).map(String.init)
                let operation = parts[0], id = parts.count > 1 ? parts[1] : ""
                targets.append(("form-\(operation)", {
                    var draft = NeuronDraft(); draft.operation = operation
                    for (key, value) in fill[operation] ?? [:] {
                        switch (key, value) {
                        case ("model", let v as String): draft.model = v
                        case ("layers", let v as String): draft.layers = v
                        case ("tokens", let v as String): draft.tokens = v
                        case ("context", let v as String): draft.context = v
                        case ("randomDirections", let v as String): draft.randomDirections = v
                        case ("capture", let v as String): draft.capture = v
                        case ("atlas", let v as String): draft.atlas = v
                        case ("atlasLayer", let v as Int): draft.atlasLayer = v
                        case ("neuronUnits", let v as String): draft.neuronUnits = v
                        case ("randomUnits", let v as String): draft.randomUnits = v
                        case ("explainerPort", let v as Int): draft.explainerPort = v
                        case ("scorerPort", let v as Int): draft.scorerPort = v
                        case ("examples", let v as String): draft.examples = v
                        case ("poles", let v as String): draft.poles = v
                        case ("stratified", let v as Bool): draft.stratified = v
                        case ("compareTo", let v as String): draft.compareTo = v
                        case ("mode", let v as String): draft.mode = v
                        case ("unitSet", let v as String): draft.unitSet = v
                        default: break
                        }
                    }
                    neurons.draft = draft
                    neurons.browser = nil
                    neurons.selected = id.isEmpty ? nil : id
                    neurons.job = id.isEmpty ? [:] : (neurons.details[id] ?? [:])
                    if !id.isEmpty && neurons.job.isEmpty {
                        var fetched = false
                        Task { await neurons.refresh(); fetched = true }
                        spin(10) { fetched }
                        neurons.job = neurons.details[id] ?? [:]
                    }
                    return view()
                }, size))
            }
        }
        if arguments.contains("--artifacts-only") {
            guard let path = ProcessInfo.processInfo.environment["DYNO_ARTIFACT_FIXTURE"],
                  let data = try? Data(contentsOf: URL(fileURLWithPath: path)),
                  let artifact = try? LabArtifact.read(data) else { return 1 }
            targets = [("lab-artifacts", { AnyView(LabArtifactView(initialArtifact: artifact)) }, CGSize(width: 1100, height: artifact.kind == "generation" ? 1400 : 850))]
        }
        if publication {
            // Omit conversations, traces, connection addresses and filesystem views.
            let allowed = ["window-run", "window-observe", "window-discover", "menu-panel"]
            targets = targets.filter { allowed.contains($0.0) }
        }

        if arguments.contains("--token-only") {
            targets = targets.filter { $0.0 == "window-inspect" }
        }
        if arguments.contains("--execution-only") {
            targets = targets.filter { $0.0 == "window-execution" }
        }

        if arguments.contains("--lab-only") {
            targets = targets.filter { $0.0 == "window-lab" }
        }

        // Both appearances: a colour that reads in one and vanishes in the
        // other is the most common way this UI can be wrong.
        let appearances: [(String, NSAppearance.Name)] = [
            ("dark", .darkAqua), ("light", .aqua),
        ]

        // The popover is presented at whatever height the content asks for;
        // measure it unconstrained to be sure it fits on a screen.
        let probe = NSHostingView(rootView: AnyView(DashboardPanel(model: model)))
        probe.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.4))
        let natural = probe.fittingSize
        let visibleHeight = NSScreen.main?.visibleFrame.height ?? 0
        print(String(format: "  panel natural height: %.0f pt (screen allows %.0f pt)%@",
                     natural.height, visibleHeight,
                     natural.height > visibleHeight ? "  ** TOO TALL **" : ""))

        if publication {
            for (suffix, appearance) in appearances {
                NSApp.appearance = NSAppearance(named: appearance)
                let status = StatusItemController(model: model)
                RunLoop.main.run(until: Date().addingTimeInterval(0.3))
                guard status.writeSnapshot(to: URL(fileURLWithPath: directory)
                    .appendingPathComponent("menu-bar-\(suffix).png")) else { return 1 }
            }
        }
        var wrote = 0
        for (name, makeView, size) in targets {
            for (suffix, appearance) in appearances {
                model.selectRunningModelForSnapshot()
                let path = (directory as NSString)
                    .appendingPathComponent("\(name)-\(suffix).png")
                if capture(view: AnyView(makeView().dynoTheme()), size: size, appearance: appearance, to: path) {
                    wrote += 1
                } else {
                    print("  FAILED \(name)-\(suffix)")
                }
            }
            print("  wrote \(name) (dark + light)")
        }
        print("  models: \(model.localModels.count)  catalog: \(model.catalog.count)  "
              + "gpu: \(String(format: "%.0f%%", model.snapshot.gpu.busyPercent))")
        return wrote == targets.count * appearances.count ? 0 : 1
    }

    /// Let samples land and the catalog load, so the images show real numbers.
    private static func waitForData(_ model: MonitorModel) {
        let deadline = Date().addingTimeInterval(15)
        while Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.2))
            if !model.catalog.isEmpty,
               !model.localModels.isEmpty,
               model.router.isReachable,
               model.snapshot.models.contains(where: { $0.stats != nil }),
               model.snapshot.interval > 0 { break }
        }
        // A little longer so async sizes and a second sample arrive.
        RunLoop.main.run(until: Date().addingTimeInterval(2.5))
    }

    /// `Dyno --browser-session <directory>`: only the browser and its bridge, for testing a model driving it without
    /// the rest of the app. The Browser tab is drawn offscreen to browser-<n>.png every few seconds. DYNO_BROWSER_MODE
    /// picks the mode; DYNO_BROWSER_APPROVE=allow or deny answers approvals; DYNO_BROWSER_SECONDS ends it (default 300).
    static func browserSession(arguments: [String]) -> Int32 {
        let directory = arguments.first { !$0.hasPrefix("--") } ?? FileManager.default.currentDirectoryPath
        try? FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        NSApplication.shared.setActivationPolicy(.accessory)
        let environment = ProcessInfo.processInfo.environment
        let browser = BrowserController.shared
        if let mode = environment["DYNO_BROWSER_MODE"].flatMap(BrowserMode.init(rawValue:)) { browser.mode = mode }
        browser.startBridge()
        guard browser.bridgeError == nil else { print(browser.bridgeError ?? ""); return 1 }
        print("Browser bridge ready"); fflush(stdout)
        let size = CGSize(width: 1280, height: 820)
        let hosting = NSHostingView(rootView: AnyView(BrowserView(browser: browser).frame(width: size.width, height: size.height).dynoTheme()))
        hosting.frame = CGRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: hosting.frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.contentView = hosting
        window.setFrameOrigin(NSPoint(x: -10_000, y: -10_000))
        window.orderBack(nil)
        let answer = environment["DYNO_BROWSER_APPROVE"]
        let end = Date().addingTimeInterval(Double(environment["DYNO_BROWSER_SECONDS"] ?? "") ?? 300)
        var shot = 0, lastShot = Date.distantPast, lastSteps = -1, approvalSeen: UUID?
        while Date() < end {
            RunLoop.main.run(until: Date().addingTimeInterval(0.2))
            if let pending = browser.approval, pending.id != approvalSeen {
                approvalSeen = pending.id
                print("Approval asked: \(pending.message)"); fflush(stdout)
                save(hosting, to: "\(directory)/browser-approval-\(shot).png"); shot += 1
                if answer == "allow" || answer == "deny" { browser.answer(answer == "allow") }
            }
            if browser.steps.count != lastSteps || Date().timeIntervalSince(lastShot) > 15 {
                lastSteps = browser.steps.count; lastShot = Date()
                RunLoop.main.run(until: Date().addingTimeInterval(1))
                save(hosting, to: "\(directory)/browser-\(shot).png"); shot += 1
                for step in browser.steps.suffix(1) { print("Step: \(step.text)\(step.outcome.map { " · \($0)" } ?? "")"); fflush(stdout) }
            }
        }
        browser.stopBridge()
        return 0
    }

    private static func save(_ view: NSView, to path: String) {
        view.layoutSubtreeIfNeeded()
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
        view.cacheDisplay(in: view.bounds, to: rep)
        try? rep.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: path))
    }

    static func capture(
        view: AnyView, size: CGSize, appearance: NSAppearance.Name, to path: String
    ) -> Bool {
        // The AppKit appearance and the SwiftUI colour scheme have to be set
        // together. Setting only the former leaves SwiftUI drawing light text
        // onto a window AppKit painted light, which comes out blank.
        let isDark = appearance == .darkAqua
        let rooted = view
            .environment(\.colorScheme, isDark ? .dark : .light)
            .background(Color(nsColor: .windowBackgroundColor))
            .frame(width: size.width, height: size.height)
        let hosting = NSHostingView(rootView: AnyView(rooted))
        hosting.frame = CGRect(origin: .zero, size: size)

        let window = NSWindow(
            contentRect: hosting.frame,
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        // Set it application-wide: a per-window appearance does not reach
        // views AppKit hosts separately, such as a ScrollView's clip view,
        // which then renders light text on a light background.
        NSApp.appearance = NSAppearance(named: appearance)
        window.appearance = NSAppearance(named: appearance)
        hosting.appearance = NSAppearance(named: appearance)
        window.contentView = hosting
        // Positioned offscreen: ordered in so AppKit lays out and draws it, but
        // never visible to the user.
        window.setFrameOrigin(NSPoint(x: -10_000, y: -10_000))
        window.orderBack(nil)

        hosting.layoutSubtreeIfNeeded()
        print("    [\((path as NSString).lastPathComponent)] natural size: "
              + "\(Int(hosting.fittingSize.width))x\(Int(hosting.fittingSize.height))")
        // Give SwiftUI a couple of runloop turns to settle its layout. Views that
        // load from a local service can ask for longer with DYNO_SNAPSHOT_SETTLE.
        let settle = Double(ProcessInfo.processInfo.environment["DYNO_SNAPSHOT_SETTLE"] ?? "") ?? 0.6
        RunLoop.main.run(until: Date().addingTimeInterval(settle))
        hosting.layoutSubtreeIfNeeded()

        guard let bitmap = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            window.close()
            return false
        }
        hosting.cacheDisplay(in: hosting.bounds, to: bitmap)
        window.close()

        guard let png = bitmap.representation(using: .png, properties: [:]) else { return false }
        return (try? png.write(to: URL(fileURLWithPath: path))) != nil
    }
}
