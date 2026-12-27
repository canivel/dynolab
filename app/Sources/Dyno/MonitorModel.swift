import Foundation
import DynoKit
import Observation
import SwiftUI

/// Owns the sampler and publishes snapshots to the UI.
///
/// Sampling costs tens of milliseconds and touches IOKit, so it runs on a
/// background queue; only the finished snapshot crosses back to the main actor.
@Observable
@MainActor
final class MonitorModel {
    /// One instance for the whole app. The SwiftUI scene and the AppKit window
    /// controller both need it, and the delegate is constructed before any view
    /// exists, so passing it down from a view does not work.
    static let shared = MonitorModel()

    private(set) var system = SystemInfo()
    private(set) var snapshot = Snapshot()
    private(set) var history = History()
    private(set) var isAvailable = false
    private(set) var startupError: String?

    // -- local model serving -------------------------------------------------
    private(set) var localModels: [LocalModel] = []
    /// Drafters (by repository) downloaded where `dyno serve` looks for them.
    private(set) var readyDrafters: Set<String> = []
    private(set) var qwen4Drafts: [Qwen4Boost: String] = [:]
    var qwen4Boost = Qwen4Boost(rawValue: UserDefaults.standard.string(forKey: "qwen4GGUFBoost") ?? "") ?? .mtp {
        didSet { UserDefaults.standard.set(qwen4Boost.rawValue, forKey: "qwen4GGUFBoost") }
    }
    private(set) var ggufModels: [LocalGGUF] = []
    /// Each model Dyno serves has its own server, so several can run at once (by model folder).
    private(set) var serverStates: [String: ServerController.State] = [:]
    /// The selected model's server: what the Models panel shows and controls.
    var serverState: ServerController.State { selectedModel.flatMap { serverStates[$0.path] } ?? .stopped }
    /// A model still loading, else one that failed to start: for the runtime popover.
    var startupState: ServerController.State {
        serverStates.values.first { $0.isBusy }
            ?? serverStates.values.first { if case .failed = $0 { return true } else { return false } } ?? .stopped
    }
    func isServing(_ path: String) -> Bool { serverStates[path]?.runningModel != nil }
    private(set) var runtime: Runtime.Kind?
    var selectedModel: LocalModel?
    /// Thinking is on unless someone turned it off. Before 0.6 the default was the model's own
    /// setting; that stored default is moved to "on" once.
    var thinkingMode: String = {
        let d = UserDefaults.standard
        if !d.bool(forKey: "serverThinkingModeMigrated") {
            d.set(true, forKey: "serverThinkingModeMigrated")
            if (d.string(forKey: "serverThinkingMode") ?? "default") == "default" { d.set("on", forKey: "serverThinkingMode") }
        }
        return d.string(forKey: "serverThinkingMode") ?? "on"
    }() {
        didSet { UserDefaults.standard.set(thinkingMode, forKey: "serverThinkingMode") }
    }
    /// "research" (every Dyno feature) or "serve" (serve only: for Claude Code, Codex and other apps; one request at a
    /// time on the fast path, no Observer history or activation capture). For the next server start.
    var serverUse: String = UserDefaults.standard.string(forKey: "serverUse") ?? "research" {
        didSet { UserDefaults.standard.set(serverUse, forKey: "serverUse") }
    }
    /// Web access (`--web`): chat requests that bring no tools can search the web and read public pages, run on this
    /// Mac. Off unless the user turns it on. For the next server start.
    var serverWebAccess: Bool = UserDefaults.standard.bool(forKey: "serverWebAccess") {
        didSet { UserDefaults.standard.set(serverWebAccess, forKey: "serverWebAccess") }
    }

    // -- router ---------------------------------------------------------------
    private(set) var router = RouterClient.Snapshot()
    var shareRouterOnNetwork = false
    var useRouter = false {
        didSet { UserDefaults.standard.set(useRouter, forKey: Defaults.useRouter) }
    }
    var routerPort: UInt16 = 8970 {
        didSet {
            UserDefaults.standard.set(Int(routerPort), forKey: Defaults.routerPort)
            routerClient.port = routerPort
        }
    }
    /// Ports worth offering: the default, plus whatever was configured.
    var knownRouterPorts: [UInt16] {
        Array(Set([8970, routerPort])).sorted()
    }
    @ObservationIgnored private let routerClient = RouterClient()
    @ObservationIgnored private let routerController = RouterController()
    private(set) var routerState: RouterController.State = .stopped
    @ObservationIgnored private var lastRouterPoll: Date = .distantPast

    // -- catalog -------------------------------------------------------------
    private(set) var catalog: [CatalogModel] = []
    private(set) var catalogError: String?
    private(set) var isSearching = false
    private(set) var downloads: [String: DownloadManager.Progress] = [:]
    var searchText: String = ""

    // -- chat -----------------------------------------------------------------
    let researchLab = ResearchLab()
    let conversations = ConversationStore()
    /// Dyno's assistant: the side panel that sets up tests and evals with the local model.
    let assistant = AssistantSession()
    /// The tab on screen, so the assistant knows what the person is looking at.
    var currentTab: MainWindow.Tab = .agents
    /// A test the assistant proposed, to load into Agents → Setup (the view takes it and clears it).
    var incomingDraft: RoomDraft?
    /// Bumped when the assistant saves an environment, so Agents → Setup lists it.
    var environmentsVersion = 0
    var generationOptions = GenerationOptions.default {
        didSet { persistGenerationOptions() }
    }
    var showThinking = true {
        didSet { UserDefaults.standard.set(showThinking, forKey: Defaults.showThinking) }
    }
    var launchOptions = LaunchOptions.default {
        didSet {
            guard let data = try? JSONEncoder().encode(launchOptions) else { return }
            UserDefaults.standard.set(data, forKey: Defaults.launchOptions)
        }
    }
    /// Set to ask the window to show chat; the window clears it once handled.
    var wantsChat = false
    /// Set to open the sandbox setup sheet; the window clears it once handled.
    var wantsSandboxSetup = false
    /// Bumped when the setup sheet closes, so views showing readiness load it again.
    var sandboxSetupVersion = 0
    /// Set to ask the window to switch tabs; the window clears it once handled.
    /// Chat needs to send you to Run when nothing is loaded.
    var requestedTab: MainWindow.Tab?
    /// A test package from Dyno Research to preview (dynolab://test/<id>).
    var incomingTestPackage: UUID?
    var catalogFormat: ModelCatalog.ModelFormat = .mlx {
        didSet { if catalogFormat != oldValue { runSearch(query: searchText) } }
    }
    @ObservationIgnored private var catalogGeneration = UUID()
    var catalogSort: ModelCatalog.Sort = .popular {
        didSet { runSearch(query: searchText) }
    }

    /// Repository ids already on disk, so the catalog can say so.
    var downloadedRepositories: Set<String> {
        Set(localModels.map(\.name))
    }

    var modelFolders: [String] {
        didSet {
            UserDefaults.standard.set(modelFolders, forKey: Defaults.modelFolders)
            rescanModels()
        }
    }

    var interval: TimeInterval {
        didSet {
            UserDefaults.standard.set(interval, forKey: Defaults.interval)
            restartTimer()
        }
    }

    var menuBarContent: MenuBarContent {
        didSet {
            UserDefaults.standard.set(menuBarContent.rawValue, forKey: Defaults.menuBarContent)
        }
    }

    @ObservationIgnored private var sampler: Sampler?
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private let queue = DispatchQueue(
        label: "com.canivel.dyno.sampler", qos: .utility
    )
    @ObservationIgnored private var isSampling = false
    /// Called after every sample. The status item's title is AppKit, not
    /// SwiftUI, so it needs a nudge rather than observation.
    @ObservationIgnored var onUpdate: (() -> Void)?
    @ObservationIgnored private var lastModelRefresh: Date = .distantPast
    /// Model discovery does loopback HTTP, so it runs far less often than the
    /// counter reads.
    @ObservationIgnored private let modelRefreshInterval: TimeInterval = 3.0
    @ObservationIgnored private var servers: [String: ServerController] = [:]
    @ObservationIgnored private let downloader = DownloadManager()
    @ObservationIgnored private var searchTask: Task<Void, Never>?

    init() {
        Defaults.register()
        let defaults = UserDefaults.standard
        interval = max(0.25, defaults.double(forKey: Defaults.interval))
        menuBarContent = MenuBarContent(
            rawValue: defaults.string(forKey: Defaults.menuBarContent) ?? ""
        ) ?? .gpuAndPower

        modelFolders = defaults.stringArray(forKey: Defaults.modelFolders) ?? []
        showThinking = defaults.object(forKey: Defaults.showThinking) as? Bool ?? true
        useRouter = defaults.bool(forKey: Defaults.useRouter)
        let storedPort = defaults.integer(forKey: Defaults.routerPort)
        routerPort = storedPort > 0 ? UInt16(storedPort) : 8970
        if let data = defaults.data(forKey: Defaults.generationOptions),
           let decoded = try? JSONDecoder().decode(GenerationOptions.self, from: data) {
            generationOptions = decoded
        }
        if let data = defaults.data(forKey: Defaults.launchOptions),
           let decoded = try? JSONDecoder().decode(LaunchOptions.self, from: data) {
            launchOptions = decoded
        }

        let override = defaults.double(forKey: Defaults.peakBandwidth)
        let sampler = Sampler(peakBandwidthOverride: override > 0 ? override : nil)
        self.sampler = sampler
        system = sampler.system
        isAvailable = sampler.isAvailable
        if !sampler.isAvailable {
            startupError = "Could not read the system telemetry counters. "
                + "GPU Monitor needs an Apple Silicon Mac."
        }
        runtime = Runtime.current
        downloader.onChange = { [weak self] progress in
            Task { @MainActor in
                guard let self else { return }
                let completed = progress.values.contains { item in
                    item.isFinished && item.error == nil && self.downloads[item.repository]?.isFinished != true
                }
                self.downloads = progress
                if completed { self.rescanModels() }
            }
        }
        routerController.onStateChange = { [weak self] state in
            Task { @MainActor in self?.routerState = state }
        }
        rescanModels()
        loadCatalog()
        start()
    }

    /// Snapshot rendering can display an existing server without taking ownership
    /// of it or starting/stopping a model in the user's running app.
    func selectRunningModelForSnapshot() {
        guard CommandLine.arguments.contains("--snapshot"),
              let served = snapshot.models.first(where: { $0.stats != nil }),
              let port = served.port else { return }
        selectedModel = localModels.first { $0.name == served.name || $0.path == served.identifier || $0.path == served.path }
        if let path = selectedModel?.path { serverStates[path] = .running(model: served.name, port: port) }
    }

    // MARK: - Catalog

    func loadCatalog() {
        runSearch(query: searchText)
    }

    /// Debounced: typing should not fire a request per keystroke.
    func searchCatalog(_ query: String) {
        searchText = query
        searchTask?.cancel()
        searchTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 350_000_000)
            guard !Task.isCancelled else { return }
            runSearch(query: query)
        }
    }

    private func runSearch(query: String) {
        isSearching = true
        catalogError = nil
        let generation = UUID(); catalogGeneration = generation
        let format = catalogFormat
        catalog = []
        Task { @MainActor in
            do {
                let results = try await ModelCatalog.search(query, sort: self.catalogSort, format: format)
                guard self.catalogGeneration == generation else { return }
                self.catalog = results
                self.isSearching = false
                if format == .mlx { await self.fillSizes(for: results, generation: generation) }
            } catch {
                guard self.catalogGeneration == generation else { return }
                self.catalog = []
                self.catalogError = error.localizedDescription
                self.isSearching = false
            }
        }
    }

    /// Sizes need a request each, so they arrive after the list rather than
    /// holding it up. Bounded concurrency keeps this polite to the hub.
    private func fillSizes(for models: [CatalogModel], generation: UUID) async {
        let ids = models.prefix(30).map(\.id)
        var sizes: [String: Int64] = [:]
        await withTaskGroup(of: (String, Int64?).self) { group in
            var running = 0
            var iterator = ids.makeIterator()
            func addNext() {
                guard let id = iterator.next() else { return }
                running += 1
                group.addTask { (id, await ModelCatalog.size(of: id)) }
            }
            for _ in 0..<min(6, ids.count) { addNext() }
            while let (id, size) = await group.next() {
                running -= 1
                if let size { sizes[id] = size }
                addNext()
            }
        }
        // Sorting by date surfaces a lot of half-finished uploads: a repo
        // claiming to be a 36B model with 20 MB of files has no weights in it
        // yet. Once a size is known, drop anything too small to be a model.
        guard catalogGeneration == generation else { return }
        let minimumUsableBytes: Int64 = 100 * 1024 * 1024
        catalog = catalog.compactMap { model in
            var model = model
            if let size = sizes[model.id] {
                guard size >= minimumUsableBytes else { return nil }
                model.sizeBytes = size
            }
            return model
        }
    }

    // MARK: - Router

    func startRouter() {
        routerController.start(port: routerPort, shareOnNetwork: shareRouterOnNetwork)
    }
    func stopRouter() { routerController.stop() }
    var routerLog: String { routerController.log }

    /// Change the router's policy while it is serving.
    func updateRouter(_ changes: [String: Any]) {
        let client = routerClient
        Task { @MainActor [weak self] in
            _ = await client.update(changes)
            self?.router = await client.fetch()
        }
    }

    func setRouterRules(_ rules: [RouterConfig.Rule]) {
        updateRouter(["rules": rules.map(\.payloadForUpdate)])
    }

    func download(_ model: CatalogModel) { downloader.download(model.id) }
    func downloadDrafter(_ drafter: DynoBoost.Drafter) { downloader.download(drafter.repository) }
    func cancelDownload(_ model: CatalogModel) { downloader.cancel(model.id) }
    func downloadBoost(_ filename: String) {
        downloader.download(Qwen4Boost.repository, filename: filename, revision: Qwen4Boost.revision)
    }
    func downloadGGUF(repository: String, filename: String) { downloader.download(repository, filename: filename) }
    func pauseDownload(_ identifier: String) { downloader.pause(identifier) }
    func continueDownload(_ identifier: String) { downloader.resume(identifier) }
    func cancelGGUF(_ identifier: String) { downloader.cancel(identifier) }
    func dismissDownload(_ repository: String) { downloader.clear(repository) }

    // MARK: - Serving models

    /// Folders Dyno scans for models: where it may delete them.
    var modelRoots: [String] {
        modelFolders + [FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".mlx-dyno/gguf").path] + ModelLibrary.defaultSearchPaths()
    }

    /// What deleting a model would move to the Trash and how much space it frees, or why it can't be deleted.
    func removalPlan(path: String, name: String) -> (targets: [URL], bytes: Int64, problem: String?) {
        do {
            let targets = try ModelRemoval.targets(for: path, roots: modelRoots)
            let serving = snapshot.models.first { served in
                let id = served.identifier
                return !id.isEmpty && (id == name || id == path || targets.contains { id.hasPrefix($0.path) || $0.path.hasPrefix(id + "/") || $0.path == id })
            }
            if let serving {
                return (targets, 0, "\(serving.name) is running on port \(serving.port.map(String.init) ?? "?"). Stop it in Models first.")
            }
            return (targets, targets.reduce(0) { $0 + ModelRemoval.size(of: $1) }, nil)
        } catch { return ([], 0, error.localizedDescription) }
    }

    /// Moves a downloaded model to the Trash and rescans. Returns an error message, or nil.
    func deleteModel(path: String, name: String) -> String? {
        let plan = removalPlan(path: path, name: name)
        if let problem = plan.problem { return problem }
        do { try ModelRemoval.trash(plan.targets) } catch { return "Couldn't move \(name) to the Trash: \(error.localizedDescription)" }
        if selectedModel?.path == path { selectedModel = nil }
        rescanModels()
        return nil
    }

    func rescanModels() {
        let folders = modelFolders
        Task.detached(priority: .utility) {
            let found = ModelLibrary.scan(extraPaths: folders)
            let gguf = GGUFModels.scan(extraPaths: folders)
            let qwen4Drafts = Qwen4Boost.drafts()
            let drafters = Set(DynoBoost.drafters.filter { DynoBoost.downloadedDrafter($0) != nil }.map(\.repository))
            await MainActor.run { [weak self] in
                guard let self else { return }
                self.localModels = found
                self.ggufModels = gguf
                self.qwen4Drafts = qwen4Drafts
                self.readyDrafters = drafters
                let selected = self.selectedModel
                if selected == nil || !(found.contains { $0.id == selected?.id } || gguf.contains { $0.path == selected?.path }) {
                    self.selectedModel = selected?.isGGUF == true ? gguf.first?.asModel : found.first
                }
            }
        }
    }

    /// Models shows MLX or GGUF models: keep the selection to the kind shown.
    func showFormat(gguf: Bool) {
        guard selectedModel?.isGGUF != gguf else { return }
        selectedModel = gguf ? ggufModels.first?.asModel : localModels.first
    }

    func addModelFolder(_ path: String) {
        guard !modelFolders.contains(path) else { return }
        modelFolders.append(path)
    }

    var serverActionError: String?
    var launchPort: Int = UserDefaults.standard.integer(forKey: Defaults.serverPort) == 0
        ? 8971 : UserDefaults.standard.integer(forKey: Defaults.serverPort)

    func openModels(for endpoint: LLMModel?) {
        if let endpoint {
            selectedModel = localModels.first { $0.path == endpoint.identifier || $0.name == endpoint.identifier }
            if let port = endpoint.port { launchPort = Int(port) }
        }
        requestedTab = .run
    }

    func canStopEndpoint(_ endpoint: LLMModel) -> Bool {
        guard let command = snapshot.processes.first(where: { $0.pid == endpoint.pid })?.command else { return false }
        return ServerController.isStoppableServer(command)
    }

    /// Started by Dyno (here or in an earlier session), as opposed to a server someone ran by hand.
    func isDynoEndpoint(_ endpoint: LLMModel) -> Bool {
        if servers.values.contains(where: { $0.ownedPID == endpoint.pid }) { return true }
        guard let command = snapshot.processes.first(where: { $0.pid == endpoint.pid })?.command else { return false }
        return ServerController.isDynoServe(command)
    }

    func stopEndpoint(_ endpoint: LLMModel) {
        serverActionError = nil
        if let owner = servers.values.first(where: { $0.ownedPID == endpoint.pid }) { owner.stop(); return }
        guard let command = snapshot.processes.first(where: { $0.pid == endpoint.pid })?.command,
              let port = endpoint.port else { return }
        do {
            try ServerController.stopDetected(pid: endpoint.pid, port: port, expectedCommand: command)
            openModels(for: endpoint)
        } catch { serverActionError = error.localizedDescription }
    }

    private func controller(for path: String) -> ServerController {
        if let existing = servers[path] { return existing }
        let controller = ServerController()
        controller.onStateChange = { [weak self] state in
            Task { @MainActor in self?.serverStates[path] = state }
        }
        servers[path] = controller
        return controller
    }

    /// The start port, or the next one after it that no model is using or loading on.
    private func freePort(from first: UInt16) -> UInt16? {
        var taken = Set(snapshot.models.compactMap(\.port))
        for (path, state) in serverStates where path != selectedModel?.path {
            if case let .running(_, port) = state { taken.insert(port) }
            if state.isBusy, let port = servers[path]?.port { taken.insert(port) }
        }
        return (first...UInt16.max).prefix(100).first { !taken.contains($0) }
    }

    func startSelectedModel() {
        guard let model = selectedModel else { return }
        serverActionError = nil
        guard !model.isIncomplete else {
            serverActionError = "\(model.shortName) didn't finish downloading: \(model.missingFiles.joined(separator: ", ")) "
                + "\(model.missingFiles.count == 1 ? "is" : "are") missing. Download it again in Discover (it resumes), then start it."
            return
        }
        if let type = model.unsupportedType {
            serverActionError = "\(model.shortName) is a \(type) model, and this version of Dyno Lab has no such architecture, "
                + "so it can't load it. If the model is new, check for an update (Dyno Lab → Check for Updates)."
            return
        }
        guard let first = UInt16(exactly: launchPort), first > 0 else {
            serverActionError = "Choose a port between 1 and 65535."; return
        }
        guard let port = freePort(from: first) else {
            serverActionError = "No free port from \(first). Choose another start port."; return
        }
        var arguments = launchOptions.arguments
        if model.isGGUF && Qwen4Boost.supports(model.path) {
            let draft = qwen4Drafts[qwen4Boost]
            if qwen4Boost != .off && launchOptions.decodeConcurrency != 1 {
                serverActionError = "Set decode concurrency to 1 or turn Dyno Boost off."
                return
            }
            if (qwen4Boost == .dflashQ4 || qwen4Boost == .dflashQ8) && draft == nil {
                serverActionError = "Download the selected DFlash2 draft file or choose MTP or Off."
                return
            }
            arguments += qwen4Boost.arguments(draft: draft)
        }
        controller(for: model.path).start(
            model: model, port: port,
            extraArguments: arguments + (serverUse == "serve" ? ["--mode", "serve"] : []) + (serverWebAccess ? ["--web"] : []) + (thinkingMode == "default" ? [] : ["--chat-template-args", thinkingMode == "on" ? "{\"enable_thinking\":true}" : "{\"enable_thinking\":false}"])
        )
    }

    func stopServer() {
        if let path = selectedModel?.path { servers[path]?.stop() }
    }

    func cancelStartups() {
        for (path, state) in serverStates where state.isBusy { servers[path]?.stop() }
    }

    /// Called when the app quits so a model server is never left orphaned.
    func shutdown() {
        conversations.saveNow()
        researchLab.stop()
        routerController.stop()
        servers.values.forEach { $0.stop() }
        stop()
    }

    var serverLog: String { selectedModel.flatMap { servers[$0.path]?.log } ?? "" }

    func start() {
        guard isAvailable else { return }
        restartTimer()
    }

    func stop() {
        timer?.invalidate()
        timer = nil
    }

    private func restartTimer() {
        timer?.invalidate()
        let timer = Timer(timeInterval: interval, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.tick() }
        }
        // .common keeps sampling alive while a menu is open.
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
        tick()
    }

    private func tick() {
        guard let sampler, !isSampling else { return }
        isSampling = true
        queue.async { [weak self] in
            let snapshot = sampler.sample()
            Task { @MainActor in
                guard let self else { return }
                self.snapshot = snapshot
                self.history.push(snapshot)
                self.isSampling = false
                self.onUpdate?()
            }
        }

        // The router is a separate process; poll it gently and independently.
        if Date().timeIntervalSince(lastRouterPoll) >= 2.0 {
            lastRouterPoll = Date()
            let client = routerClient
            Task { @MainActor [weak self] in
                let snapshot = await client.fetch()
                self?.router = snapshot
            }
        }

        if Date().timeIntervalSince(lastModelRefresh) >= modelRefreshInterval {
            lastModelRefresh = Date()
            let processes = snapshot.processes
            Task.detached(priority: .utility) {
                await sampler.refreshModels(processes: processes)
            }
        }
    }

    private func persistGenerationOptions() {
        guard let data = try? JSONEncoder().encode(generationOptions) else { return }
        UserDefaults.standard.set(data, forKey: Defaults.generationOptions)
    }

    func resetHistory() {
        history.reset()
    }
}
