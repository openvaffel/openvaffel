// pagecheck: runs the behaviour checks of OpenVaffel's own pages in WebKit,
// headless, as scripts/page-checks.sh and CI do: the main window
// (runner/pages/manager.html) and the conversation column (talk.html).
//
//   pagecheck <repo> [--only text] [--jobs n] [--timeout s] [--verbose]
//
// For each page it builds a copy (the page unchanged, with
// runner/pages/tests/stub.js, harness.js, checks/<page>/*.js and the real `oa`
// bridge from runner/src/serve.rs inlined before it), then loads it once per
// check in a fresh offscreen WKWebView and collects what the check reports. Exit 0 only if every check
// passed (and there were some); 1 if any failed; 2 if it couldn't run.
import Cocoa
import WebKit

setvbuf(stdout, nil, _IOLBF, 0)
var args = Array(CommandLine.arguments.dropFirst())
func opt(_ k: String) -> String? {
    guard let i = args.firstIndex(of: k), i + 1 < args.count else { return nil }
    let v = args[i + 1]; args.removeSubrange(i...i + 1); return v
}
func flag(_ k: String) -> Bool { if let i = args.firstIndex(of: k) { args.remove(at: i); return true }; return false }
func die(_ s: String) -> Never { FileHandle.standardError.write((s + "\n").data(using: .utf8)!); exit(2) }

let only = opt("--only"), jobs = max(1, Int(opt("--jobs") ?? "4") ?? 4), timeout = Double(opt("--timeout") ?? "30") ?? 30
let verbose = flag("--verbose")
guard args.count == 1 else { die("usage: pagecheck <repo> [--only text] [--jobs n] [--timeout s] [--verbose]") }
let repo = URL(fileURLWithPath: args[0]).standardizedFileURL

func read(_ rel: String) -> String {
    guard let s = try? String(contentsOf: repo.appendingPathComponent(rel), encoding: .utf8) else { die("can't read \(rel)") }
    return s
}
func count(_ s: String, _ part: String) -> Int { s.components(separatedBy: part).count - 1 }

// ---- The page ---------------------------------------------------------------

// The bridge exactly as the Runner gives it to the window: the raw string in
// `oa_bridge`, with format!'s escapes undone. `{win}` comes from the check.
func bridge() -> String {
    let src = read("runner/src/serve.rs")
    guard let fn = src.range(of: "pub(crate) fn oa_bridge"),
          let open = src.range(of: "r#\"", range: fn.upperBound..<src.endIndex),
          let close = src.range(of: "\"#", range: open.upperBound..<src.endIndex) else {
        die("runner/src/serve.rs: oa_bridge's script not found")
    }
    var js = String(src[open.upperBound..<close.lowerBound])
    for k in ["{name}", "{win}"] where count(js, k) != 1 { die("runner/src/serve.rs: oa_bridge should use \(k) once") }
    js = js.replacingOccurrences(of: "{name}", with: "\"OpenVaffel\"")
        .replacingOccurrences(of: "{win}", with: "(window.PAGECHECK_WIN === true)")
        .replacingOccurrences(of: "{{", with: "{").replacingOccurrences(of: "}}", with: "}")
    if js.range(of: #"\{[a-z_]+\}"#, options: .regularExpression) != nil { die("runner/src/serve.rs: oa_bridge has a format argument pagecheck doesn't know") }
    return js
}

func script(_ js: String, _ name: String) -> String {
    if js.lowercased().contains("</script") { die("\(name) contains </script>, which would end its script early") }
    return "<script>\n\(js)\n</script>\n"
}

// The pages checked: each is runner/pages/<name>.html, with its checks in checks/<name>/.
let pageNames = ["manager", "talk"]

func buildPage(_ name: String) -> String {
    let rel = "runner/pages/\(name).html", page = read(rel)
    let anchor = "<meta charset=\"utf-8\">"
    guard count(page, anchor) == 1, count(page, "<script>") == 1, count(page, "</script>") == 1 else {
        die("\(rel): expected one <meta charset=\"utf-8\">, one <script> and one </script>")
    }
    let dir = repo.appendingPathComponent("runner/pages/tests/checks/\(name)")
    let files = ((try? FileManager.default.contentsOfDirectory(atPath: dir.path)) ?? []).filter { $0.hasSuffix(".js") }.sorted().map { "\(name)/\($0)" }
    var head = script(read("runner/pages/tests/stub.js"), "stub.js") + script(read("runner/pages/tests/harness.js"), "harness.js")
    for f in files {
        // Each file in its own function: its names stay out of the page's, and
        // `PC.loaded` runs only if the whole file did.
        let js = read("runner/pages/tests/checks/" + f)
        head += script("(() => {\n\(js)\n})();\nPC.loaded(\(String(reflecting: f)));", f)
    }
    let expected = files.map { String(reflecting: $0) }.joined(separator: ", ")
    head += script("PC.page = \(String(reflecting: name));\nPC.expected = [\(expected)];\nPC.boot();", "boot") + script(bridge(), "the oa bridge")
    return page.replacingOccurrences(of: anchor, with: anchor + "\n" + head)
}

let base = repo.appendingPathComponent("target/pagecheck", isDirectory: true)
try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
var html: [String: String] = [:]
for name in pageNames {
    html[name] = buildPage(name)
    let built = base.appendingPathComponent("\(name).html")
    do { try html[name]!.write(to: built, atomically: true, encoding: .utf8) } catch { die("can't write \(built.path): \(error)") }
}

// ---- Running ------------------------------------------------------------------

final class Run: NSObject, WKScriptMessageHandler, WKNavigationDelegate {
    let id: String, page: String, done: (String, [String: Any]?) -> Void
    var win: NSWindow?, view: WKWebView?, timer: Timer?, finished = false
    init(_ page: String, _ id: String, done: @escaping (String, [String: Any]?) -> Void) { self.page = page; self.id = id; self.done = done }

    func start() {
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .nonPersistent()
        // The window is off screen: without this, WebKit slows a hidden
        // page's timers, and the page's own polling (every few hundred ms)
        // runs late on a busy machine. Private switches, set only if there.
        // (Key-value coding finds a `_set<Key>:` setter and passes a real false.)
        for key in ["hiddenPageDOMTimerThrottlingEnabled", "pageVisibilityBasedProcessSuppressionEnabled"] {
            let setter = "_set" + key.prefix(1).uppercased() + key.dropFirst() + ":"
            if cfg.preferences.responds(to: NSSelectorFromString(setter)) { cfg.preferences.setValue(false, forKey: key) }
        }
        let pick = "window.PAGECHECK_PICK = \(String(reflecting: id));"
        cfg.userContentController.addUserScript(WKUserScript(source: pick, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        cfg.userContentController.add(self, name: "pagecheck")
        let size = NSRect(x: 0, y: 0, width: 900, height: 720)
        let w = NSWindow(contentRect: size.offsetBy(dx: -20000, dy: -20000), styleMask: [.borderless], backing: .buffered, defer: false)
        w.isReleasedWhenClosed = false
        let v = WKWebView(frame: size, configuration: cfg)
        v.navigationDelegate = self
        w.contentView = v
        w.orderFrontRegardless()
        win = w; view = v
        v.loadHTMLString(html[page]!, baseURL: base)
        timer = Timer.scheduledTimer(withTimeInterval: timeout, repeats: false) { [weak self] _ in self?.finish(nil) }
    }
    func userContentController(_ c: WKUserContentController, didReceive m: WKScriptMessage) {
        guard let s = m.body as? String, let d = s.data(using: .utf8), let r = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return }
        finish(r)
    }
    func webView(_ w: WKWebView, didFail n: WKNavigation!, withError e: Error) { finish(["type": "result", "id": id, "checks": [["name": "the page loads", "pass": false, "detail": "\(e)"]]]) }
    func webViewWebContentProcessDidTerminate(_ w: WKWebView) { finish(["type": "result", "id": id, "checks": [["name": "the page's process stays up", "pass": false, "detail": "WebKit's content process ended"]]]) }
    func finish(_ r: [String: Any]?) {
        if finished { return }
        finished = true
        timer?.invalidate()
        view?.configuration.userContentController.removeScriptMessageHandler(forName: "pagecheck")
        view?.navigationDelegate = nil
        win?.close()
        let me = self
        DispatchQueue.main.async { me.done(me.id, r) }
    }
}

let app = NSApplication.shared
// No App Nap while the checks run: a napping process's timers run late.
let awake = ProcessInfo.processInfo.beginActivity(options: [.userInitiated, .latencyCritical], reason: "page checks")
app.setActivationPolicy(.prohibited)
var live: [String: Run] = [:]
var queue: [(String, String)] = [], results: [(String, [String: Any]?)] = []
var total = 0

func next() {
    while live.count < jobs, !queue.isEmpty {
        let (page, id) = queue.removeFirst()
        let r = Run(page, id) { id, res in
            live[id] = nil
            results.append((id, res))
            report(id, res)
            if queue.isEmpty && live.isEmpty { finishAll() } else { next() }
        }
        live[id] = r
        r.start()
    }
}

var failedChecks = 0, passedChecks = 0, failedTests = 0
var perArea: [String: (pass: Int, fail: Int)] = [:]
func report(_ id: String, _ res: [String: Any]?) {
    let area = String(id.split(separator: "/").first ?? "")
    guard let res = res, let checks = res["checks"] as? [[String: Any]] else {
        failedTests += 1; failedChecks += 1
        perArea[area, default: (0, 0)].fail += 1
        print("FAIL \(id): no result within \(Int(timeout)) s (the check hung, or the page never started)")
        return
    }
    var bad = 0
    for c in checks {
        let pass = c["pass"] as? Bool ?? false, name = c["name"] as? String ?? "?"
        if pass { passedChecks += 1; perArea[area, default: (0, 0)].pass += 1 } else { bad += 1; failedChecks += 1; perArea[area, default: (0, 0)].fail += 1 }
        if !pass { print("FAIL \(id): \(name)" + ((c["detail"] as? String).map { $0.isEmpty ? "" : "\n       \($0)" } ?? "")) }
        else if verbose { print("ok   \(id): \(name)") }
    }
    if checks.isEmpty { bad += 1; failedChecks += 1; print("FAIL \(id): made no checks") }
    if bad > 0 { failedTests += 1; if verbose, let ops = res["ops"] as? [String] { print("       ops: \(ops.joined(separator: " "))") } }
}

func finishAll() {
    print("")
    for (a, n) in perArea.sorted(by: { $0.key < $1.key }) {
        print(a.padding(toLength: 10, withPad: " ", startingAt: 0) + String(format: "%4d passed %4d failed", n.pass, n.fail))
    }
    print("\(total) scenarios, \(passedChecks) checks passed, \(failedChecks) failed")
    print("built pages: \(base.path)/{\(pageNames.joined(separator: ","))}.html")
    exit(failedChecks == 0 && passedChecks > 0 ? 0 : 1)
}

// First each page's list of checks (a load with no check picked), then each check.
var listing = pageNames
func listNext() {
    guard !listing.isEmpty else {
        total = queue.count
        if queue.isEmpty { die("no checks match \(only ?? "")") }
        return next()
    }
    let page = listing.removeFirst()
    let lister = Run(page, "list") { _, res in
        live["list:" + page] = nil
        guard let res = res, let ids = res["ids"] as? [String] else { die("\(page).html didn't list its checks (a check file may not parse; open \(base.path)/\(page).html#list in Safari)") }
        let errs = (res["errors"] as? [String]) ?? []
        if !errs.isEmpty { die("the check files didn't load:\n  " + errs.joined(separator: "\n  ")) }
        if ids.isEmpty { die("\(page).html has no checks") }
        queue += ids.filter { only == nil || $0.contains(only!) }.map { (page, $0) }
        listNext()
    }
    live["list:" + page] = lister
    lister.start()
}
DispatchQueue.main.async { listNext() }
app.run()
