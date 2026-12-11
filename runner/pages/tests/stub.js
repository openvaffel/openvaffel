// A stand-in for the Helper and the Runner, for the page checks
// (scripts/page-checks.sh). OpenVaffel's own pages (manager.html, the main
// window; talk.html, the column beside an app being made) talk to it only through
// `window.oa` (runner/src/serve.rs `oa_bridge`, copied in as it is) and
// `window.__TAURI_INTERNALS__.invoke`; this answers every command it sends
// from a small world `W` that checks set up and change.
//
// Helper requests (`helper_start` with `{op, ...}`) are answered the way
// cli/src/helper.rs `handle` answers them, with the shapes it uses:
// `{ok: ...}` or `{error: "..."}`. An op the Helper doesn't know, or a request
// missing a field the `Request` enum needs, is a failed check, not an answer.
//
// Everything lives under `window.PCSTUB`: the page's own top-level names
// (`$`, `run`, `S`, `A`, ...) are global, and one declared twice would stop
// a whole script.
(() => {
  "use strict";
  const PROVIDERS = [
    // core/prompts/providers.json, then OpenVaffel's own (core/src/account.rs `provider`).
    { id: "anthropic", name: "Anthropic", key_env: "ANTHROPIC_API_KEY", kind: "claude", key_url: "https://console.anthropic.com/settings/keys" },
    { id: "fireworks", name: "Fireworks", key_env: "FIREWORKS_API_KEY", kind: "cloud", key_url: "https://fireworks.ai/account/api-keys" },
    { id: "groq", name: "Groq", key_env: "GROQ_API_KEY", kind: "cloud", key_url: "https://console.groq.com/keys" },
    { id: "huggingface", name: "Hugging Face", key_env: "HF_TOKEN", kind: "cloud", key_url: "https://huggingface.co/settings/tokens" },
    { id: "lmstudio", name: "LM Studio", key_env: null, kind: "local" },
    { id: "ollama", name: "Ollama", key_env: null, kind: "local" },
    { id: "openrouter", name: "OpenRouter", key_env: "OPENROUTER_API_KEY", kind: "cloud", key_url: "https://openrouter.ai/keys" },
    { id: "openvaffel", name: "OpenVaffel", key_env: null, kind: "openvaffel" },
    { id: "together", name: "Together", key_env: "TOGETHER_API_KEY", kind: "cloud", key_url: "https://api.together.xyz/settings/api-keys" },
    { id: "vllm", name: "vLLM", key_env: null, kind: "local" },
  ];
  // Words the Helper and core say, as they say them.
  const SAID = {
    signedOut: "Sign in to use OpenVaffel's model.", // core/src/account.rs SIGNED_OUT
    proOnly: "The best model comes with Pro.", // PRO_ONLY
    badKey: name => name + " didn't accept that key.", // core/src/model.rs Test::BadKey
    noList: name => "Couldn't get " + name + "'s model list.",
    pasteFirst: name => "Paste your " + name + " key first.",
    notAnApp: "That app isn't in OpenVaffel any more.", // core/src/manage.rs NOT_AN_APP
    notAPicture: "Choose a PNG, JPEG or SVG picture.", // NOT_A_PICTURE
  };
  // Fields each op needs (the `Request` enum's fields without #[serde(default)]).
  const NEEDS = {
    make: ["request"], rename: ["app", "name"], change: ["app", "request"], save_change: ["app"], discard_change: ["app"],
    versions: ["app"], restore: ["app", "version"], undo: ["app"], list: [], open: ["app"], settings: [],
    share_export: ["app"], reveal: ["app"], set_icon: ["app", "file"], delete: ["app"], publish: ["app", "name", "tagline", "category", "licence"], my_apps: [], share_peek: ["file"], share_install: ["file"], explore_list: [], explore_image: ["id"],
    explore_install: ["id", "shown"], explore_link: ["link"], models: ["provider"], connect: ["provider", "model"],
    settings_set: [], key_remove: ["provider"], limits_set: ["monthly"], account_status: [],
    sign_in_start: ["email"], sign_in_verify: ["email", "code"], oauth_providers: [], oauth_start: ["provider"],
    oauth_cancel: [], oauth_finish: ["link"], set_profile: ["name", "handle"], sign_out: [], account_summary: [],
    pro_checkout: [], billing_portal: [], delete_account: [], update_status: [], updates_set: ["auto"], update_check: [], update_install: [],
  };

  const W = {
    // The Helper's world. Checks change these in a scenario's setup (before the
    // page starts) or while it runs.
    configured: true, provider: "openvaffel", build_model: "openvaffel", monthly_limit: 20,
    keys: new Set(), // providers with a saved key
    session: null, // the account (core `Summary`) when signed in
    code: "123456", // the code the email has
    local: { ollama: { up: false, models: [] }, lmstudio: { up: false, models: [] }, vllm: { up: false, models: [] } },
    oauth: [], // Google, Apple: as the server lists them
    oauthWaiting: null, oauthState: "s1",
    badKeys: new Set(), // keys a service refuses
    apps: [], drafts: [], inbox: [], shared: {},
    win: false, // the Helper on Windows: Share shows the file in File Explorer instead of a sheet
    // talk.html: what `talk_state` answers (runner/src/talk.rs), and its app's id when it isn't a draft.
    talk: null, talkApp: "tea-timer",
    versions: [], // what `versions` answers for the column's app (core versions list)
    paddleCustomer: false, // Paddle knows the account (it paid once) without it being on Pro now
    gallery: [], galleryNow: {}, // listings; the server's newer listing by id
    mine: {}, // where each app here stands in the Gallery, by its id (core gallery `Status`)
    update: { updates: false, auto: true },
    nextDraft: 1,
    // What was asked, in order: {op, req, n} for Helper ops; {cmd, args} for the rest.
    log: [], cmds: [], answered: [], problems: [],
  };

  const view = () => {
    const signed = !!W.session;
    const providers = PROVIDERS.map(p => ({
      id: p.id, name: p.name, needs_key: !!p.key_env,
      has_key: p.id === "openvaffel" ? signed : p.key_env ? W.keys.has(p.id) : true,
      base_url: "", kind: p.kind, key_url: p.key_url || null,
    }));
    const ready = W.configured && providers.some(p => p.id === W.provider && p.has_key);
    return { provider: W.provider, build_model: W.build_model, providers, ready, first_run: !W.configured,
      monthly_limit: W.monthly_limit, spent_this_month: 0, signed_in: signed };
  };
  // core/src/account.rs `credits_words`.
  const creditWords = x => {
    const n = Math.max(0, Number(x) || 0), s = String(n >= 10 ? Math.floor(n + 1e-9) : Math.floor((n + 1e-9) * 10) / 10);
    return s === "1" ? "1 credit" : s + " credits";
  };
  // `Summary::left_words`: credits from a server that counts them, else builds.
  const words = a => {
    if (a.credits && typeof a.credits.left === "number") return creditWords(a.credits.left) + " left";
    const { low, high } = a.left.builds, when = a.plan === "pro" ? "this month" : "today";
    return high === 0 ? "No builds left " + when : low === 1 && high === 1 ? "About 1 build left " + when : low === high ? "About " + low + " builds left " + when : "About " + low + "-" + high + " builds left " + when;
  };
  const accountView = () => W.session ? { signed_in: true, account: JSON.parse(JSON.stringify(W.session)), left: words(W.session) } : { signed_in: false };
  const prov = id => PROVIDERS.find(p => p.id === id);

  // One Helper op: the value of its `ok`, or a thrown Error for `{error}`.
  const OPS = {
    settings: () => view(),
    list: () => ({ apps: W.apps }),
    account_summary: () => accountView(),
    account_status: () => ({ signed_in: !!W.session }),
    oauth_providers: () => ({ providers: W.oauth }),
    update_status: () => W.update,
    updates_set: r => { W.update = Object.assign({}, W.update, { auto: r.auto }); return W.update; },
    update_check: () => W.update,
    update_install: () => ({ installing: true }),
    models: r => {
      const p = prov(r.provider);
      if (!p) throw new Error("no provider called " + r.provider);
      if (p.id === "openvaffel") return W.session ? { models: W.session.plan === "pro" ? ["openvaffel", "openvaffel-best"] : ["openvaffel"] } : { models: [], message: SAID.signedOut };
      if (p.id === "anthropic") return { models: ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"] };
      const l = W.local[p.id];
      if (l) return l.up ? { models: l.models.slice() } : { models: [], message: SAID.noList(p.name) };
      return W.keys.has(p.id) ? { models: ["some/model"] } : { models: [], message: SAID.noList(p.name) };
    },
    connect: r => {
      const p = prov(r.provider), model = String(r.model).trim();
      if (!p) throw new Error("no provider called " + r.provider);
      if (p.id === "openvaffel") {
        if (!W.session) return { connected: false, message: SAID.signedOut };
        const offered = W.session.plan === "pro" ? ["openvaffel", "openvaffel-best"] : ["openvaffel"];
        if (!offered.includes(model)) return { connected: false, message: model === "openvaffel-best" ? SAID.proOnly : "OpenVaffel doesn't offer that model." };
        Object.assign(W, { provider: p.id, build_model: model, configured: true });
        return { connected: true };
      }
      const fresh = r.key ? String(r.key).trim() : "";
      if (p.key_env && !fresh && !W.keys.has(p.id)) return { connected: false, message: SAID.pasteFirst(p.name) };
      if (fresh && W.badKeys.has(fresh)) return { connected: false, message: SAID.badKey(p.name), bad_key: true };
      const l = W.local[p.id];
      if (l && !(l.up && l.models.includes(model))) return { connected: false, message: p.name + " isn't answering." };
      if (fresh) W.keys.add(p.id);
      Object.assign(W, { provider: p.id, build_model: model, configured: true });
      return { connected: true };
    },
    settings_set: r => { if (r.provider) W.provider = r.provider; if (r.build_model) W.build_model = r.build_model; return { saved: true }; },
    key_remove: r => {
      const p = prov(r.provider);
      if (!p || !p.key_env) throw new Error("no key to remove for " + r.provider);
      W.keys.delete(p.id);
      const switched = W.configured && W.provider === p.id;
      if (switched) { W.provider = "openvaffel"; W.build_model = "openvaffel"; }
      return { settings: view(), switched };
    },
    limits_set: r => { if (!(r.monthly > 0)) throw new Error("the limit must be more than $0"); W.monthly_limit = r.monthly; return { saved: true }; },
    sign_in_start: () => ({ sent: true }),
    sign_in_verify: r => {
      if (r.code !== W.code) throw new Error("That code isn't right. Check the email, or send a new one.");
      W.session = PCSTUB.account({ email: r.email });
      return Object.assign(accountView(), { created: true });
    },
    oauth_start: r => { W.oauthWaiting = r.provider; return { waiting: true }; },
    oauth_cancel: () => { W.oauthWaiting = null; return { waiting: false }; },
    oauth_finish: r => {
      const m = /^openvaffel:\/\/signin\?(.*)$/i.exec(r.link);
      if (!m) return { ignored: true };
      const q = new URLSearchParams(m[1]);
      if (!W.oauthWaiting) return { waiting: false };
      if (q.get("state") !== W.oauthState) return { ignored: true };
      const provider = W.oauthWaiting; W.oauthWaiting = null;
      // core/src/account.rs `oauth_stopped`, for the stops checks use.
      const STOPPED = { cancelled: "Sign-in was cancelled.", no_email: "Google didn't share an email address. Try again, or continue with email." };
      if (q.get("error")) return { stopped: q.get("error"), message: STOPPED[q.get("error")] || "Signing in didn't work. Try again in a moment." };
      W.session = PCSTUB.account({ email: "oauth@example.com" });
      return Object.assign(accountView(), { created: false });
    },
    set_profile: r => { W.session.name = r.name; W.session.handle = r.handle; return accountView(); },
    sign_out: () => { W.session = null; return { signed_in: false, revoked: true, note: null }; },
    pro_checkout: () => ({ url: "https://checkout.example/pro" }),
    // Paddle's portal: only for an account Paddle knows (on Pro here, or `W.paddleCustomer`).
    billing_portal: () => {
      if (!W.session) throw new Error("Sign in to OpenVaffel to do this.");
      if (W.session.plan !== "pro" && !W.paddleCustomer) throw new Error("This account has no Pro subscription to manage.");
      return { opened: true };
    },
    // The server refuses while Pro still renews (on Pro, not set to cancel); deleted, the session goes here too.
    delete_account: () => {
      if (!W.session) throw new Error("Sign in to OpenVaffel to do this.");
      if (W.session.plan === "pro" && !W.session.cancels_at) return { deleted: false, cancel_pro_first: true };
      W.session = null;
      return { deleted: true, signed_in: false };
    },
    make: r => {
      const id = "d" + W.nextDraft++;
      W.drafts.unshift({ id, request: r.request, name: null, phase: "planning", started: 0, part: null, parts: 0 });
      return { draft: id };
    },
    open: () => ({ opened: true }),
    share_peek: r => { const s = W.shared[r.file]; if (!s) throw new Error("That file isn't an app shared from OpenVaffel."); return s; },
    share_export: r => {
      const a = W.apps.find(x => x.id === r.app) || (W.talk && W.talk.moved && W.talk.moved.id === r.app && { name: W.talk.name });
      if (!a) throw new Error("no app called " + r.app);
      return W.win ? { file: "C:\\Users\\ada\\Downloads\\" + a.name + ".vaffel", revealed: true } : { file: "/sharing/1/" + a.name + ".vaffel", revealed: false };
    },
    reveal: r => { if (!W.apps.some(x => x.id === r.app)) throw new Error("no app called " + r.app); return { revealed: true }; },
    // core/src/make.rs `rename`: the name as kept (checks put a different one in front to show a number added).
    rename: r => {
      const a = W.apps.find(x => x.id === r.app), name = String(r.name).trim();
      if (!a) throw new Error("no app called " + r.app);
      if (!name || /[/:]/.test(name)) throw new Error("Choose a name without / or :");
      a.name = name;
      return { id: a.id, name };
    },
    // core/src/manage.rs: a saved app's id only, never a path.
    set_icon: r => {
      const a = W.apps.find(x => x.id === r.app);
      if (!a) throw new Error(SAID.notAnApp);
      if (!/\.(png|jpe?g|svg)$/i.test(r.file)) throw new Error(SAID.notAPicture);
      a.icon = "data:image/png;base64,TkVXIElDT04=";
      return { id: a.id, name: a.name, icon: a.icon };
    },
    delete: r => {
      const i = W.apps.findIndex(x => x.id === r.app);
      if (i < 0) throw new Error(SAID.notAnApp);
      const [a] = W.apps.splice(i, 1);
      return { deleted: true, id: a.id, name: a.name };
    },
    // cli/src/helper.rs `Publish`: signed out or with no name and @handle, nothing is sent.
    publish: r => {
      if (!W.apps.some(x => x.id === r.app)) throw new Error("no app called " + r.app);
      if (!W.session) return { needs_sign_in: true };
      if (!W.session.handle || !W.session.name) return { needs_profile: true };
      W.mine[r.app] = { state: "waiting" };
      return { sent: true, listing: r.app + "--" + W.session.handle.replace(/_/g, "-"), status: { state: "waiting" } };
    },
    // The column over a saved app loads its versions shortly after it opens.
    versions: () => ({ versions: JSON.parse(JSON.stringify(W.versions)) }),
    my_apps: () => W.session ? { signed_in: true, apps: JSON.parse(JSON.stringify(W.mine)) } : { signed_in: false, apps: {} },
    share_install: r => { if (!W.session) return { needs_sign_in: true }; const s = W.shared[r.file] || {}; return { id: "app-" + (r.name || s.name), name: r.name || s.name }; },
    explore_list: () => ({ apps: W.gallery }),
    explore_image: () => ({ src: "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4=" }),
    explore_install: r => {
      const now = W.galleryNow[r.id] || W.gallery.find(e => e.id === r.id);
      if (!now) throw new Error("The Gallery has no app called " + r.id);
      if (!W.session) return { needs_sign_in: true };
      if (now.version !== r.shown.version || now.sha256 !== r.shown.sha256) return { changed: now };
      return { id: "app-" + r.id, name: now.name, opened: true };
    },
    explore_link: r => {
      const id = (/^openvaffel:\/\/(?:explore|gallery)\/([^/?#]*)/i.exec(r.link) || [])[1];
      const e = W.gallery.find(x => x.id === id);
      if (!e) throw new Error("The Gallery has no app called " + id);
      return { opened: false, listing: e, prompt: "" };
    },
  };

  // Answers checks put in front of the world: `fn(req)` returns `{ok}`, `{error}`,
  // or undefined to let the world answer.
  const overrides = [];
  // Requests held until a check lets them go.
  const holds = [], held = [];
  let jobN = 0;
  const jobs = new Map();

  function answer(req) {
    for (const o of overrides.slice()) {
      if (o.op !== req.op || (o.match && !o.match(req))) continue;
      const a = typeof o.fn === "function" ? o.fn(req) : o.fn;
      if (a === undefined) continue;
      if (o.once) overrides.splice(overrides.indexOf(o), 1);
      return a;
    }
    if (!OPS[req.op]) { W.problems.push("the stub has no answer for " + req.op + " (add one to OPS)"); return { error: "no answer for " + req.op }; }
    // An Error the stub throws on purpose is the Helper's {error}; anything else is the stub's own bug.
    try { return { ok: OPS[req.op](req) }; } catch (e) { if (e.constructor !== Error) W.problems.push("the stub broke answering " + req.op + ": " + e); return { error: e.message }; }
  }
  function settle(job) {
    job.done = answer(job.req);
    W.answered.push({ op: job.req.op, req: job.req, done: job.done });
    for (const w of job.waiters.splice(0)) w();
  }

  // What a page may ask (runner/src/helper.rs `vet`): the main window anything;
  // the column over a draft only to share it once saved (the Runner names the
  // app), over an app only its changes. Anything else is refused at the start.
  const TALK_APP_OPS = ["change", "save_change", "discard_change", "versions", "restore", "undo"];
  function vet(req) {
    if (window.PC.page !== "talk") return null;
    const making = W.talk && W.talk.mode === "making";
    if (making && req.op === "share_export") {
      const id = W.talk.moved && W.talk.moved.id;
      if (!id) return "save it as an app first";
      req.app = id; return null;
    }
    if (!making && TALK_APP_OPS.includes(req.op)) { req.app = W.talkApp; return null; }
    return "not allowed";
  }
  function start(req) {
    if (!req || typeof req !== "object" || typeof req.op !== "string") { W.problems.push("a request without an op: " + JSON.stringify(req)); return Promise.reject("bad request"); }
    req = JSON.parse(JSON.stringify(req));
    if (!NEEDS[req.op]) { W.problems.push("the Helper has no op called " + req.op); return Promise.resolve(failJob(req, "bad request (" + req.op + ")")); }
    const refused = vet(req);
    if (refused) { W.log.push({ op: req.op, req, n: W.log.length, refused }); return Promise.reject(refused); }
    const need = NEEDS[req.op];
    if (!need) { W.problems.push("the Helper has no op called " + req.op); return Promise.resolve(failJob(req, "bad request (" + req.op + ")")); }
    const missing = need.filter(k => req[k] === undefined || req[k] === null);
    if (req.op === "explore_install" && req.shown) for (const k of ["version", "sha256", "powers"]) if (req.shown[k] === undefined) missing.push("shown." + k);
    if (missing.length) { W.problems.push(req.op + " sent without " + missing.join(", ")); return Promise.resolve(failJob(req, "bad request (" + req.op + ")")); }
    W.log.push({ op: req.op, req: JSON.parse(JSON.stringify(req)), n: W.log.length });
    // The Runner refuses a request outright only when the page may not ask it.
    if (PCSTUB.rejectStart.has(req.op)) return Promise.reject("not allowed");
    const job = { id: ++jobN, req, done: null, waiters: [], polls: 0 };
    jobs.set(job.id, job);
    const h = holds.find(h => h.op === req.op && (!h.match || h.match(req)));
    if (h) { held.push(job); if (h.once) holds.splice(holds.indexOf(h), 1); }
    else settle(job);
    return Promise.resolve(job.id);
  }
  function failJob(req, msg) { const job = { id: ++jobN, req, done: { error: msg }, waiters: [], polls: 0 }; jobs.set(job.id, job); return job.id; }
  function poll(id) {
    const job = jobs.get(id);
    if (!job) return Promise.reject("no such job");
    job.polls++;
    if (PCSTUB.rejectPoll.has(job.req.op)) return Promise.reject("The Helper stopped answering.");
    const reply = () => ({ line: null, done: job.done, preview: null, preview_n: 0, thought: null });
    // The real path once in a while: not done yet, then done at the next poll.
    if (PCSTUB.slowPolls && job.polls === 1 && job.done) return Promise.resolve({ line: null, done: null, preview: null, preview_n: 0, thought: null });
    if (job.done) return Promise.resolve(reply());
    // Held: the poll waits for the answer rather than coming back every 350 ms.
    return new Promise(res => job.waiters.push(() => res(reply())));
  }

  const COMMANDS = {
    helper_start: a => start(a.req),
    helper_poll: a => poll(a.job),
    helper_stop: () => Promise.resolve(null),
    drafts_list: () => Promise.resolve(JSON.parse(JSON.stringify(W.drafts))),
    draft_show: () => Promise.resolve(null),
    shared_pending: () => Promise.resolve(W.inbox.splice(0)),
    quit_for_update: () => PCSTUB.quitFails ? Promise.reject("not allowed") : Promise.resolve(null),
    // The system share sheet at `rect` (CSS px of the page), for a file the Helper wrote.
    share_sheet: a => {
      const r = a.rect || {};
      if (typeof a.file !== "string" || !["x", "y", "w", "h"].every(k => typeof r[k] === "number")) W.problems.push("share_sheet sent without a file and a rect: " + JSON.stringify(a));
      return PCSTUB.sheetFails ? Promise.reject(PCSTUB.sheetFails) : Promise.resolve(null);
    },
    // Change Icon…'s open panel (runner/src/pick.rs): the file picked, or null when cancelled.
    pick_icon: () => {
      if (window.PC.page === "talk") W.problems.push("pick_icon from the column: the Runner refuses it");
      return PCSTUB.pickFails ? Promise.reject(PCSTUB.pickFails) : Promise.resolve(PCSTUB.picked);
    },
    // A saved app's own column: its Share button (runner/src/share.rs `share_this_app`).
    share_this_app: a => {
      const r = a.rect || {};
      if (!["x", "y", "w", "h"].every(k => typeof r[k] === "number")) W.problems.push("share_this_app sent without a rect: " + JSON.stringify(a));
      if (W.talk && W.talk.mode === "making") W.problems.push("share_this_app from a draft's column: the Runner refuses it");
      return PCSTUB.sheetFails ? Promise.reject(PCSTUB.sheetFails) : Promise.resolve(null);
    },
    // The column's own (runner/src/talk.rs), answered for talk.html.
    talk_state: () => W.talk ? Promise.resolve(JSON.parse(JSON.stringify(W.talk))) : Promise.reject("no state yet"),
    talk_ask: () => Promise.resolve(null), talk_choose: () => PCSTUB.chooseFails ? Promise.reject(PCSTUB.chooseFails) : Promise.resolve(null), talk_note: () => Promise.resolve(null),
    talk_continue: () => Promise.resolve(null), talk_stop: () => Promise.resolve(null), talk_code: () => Promise.resolve([]),
    talk_close: () => Promise.resolve(null), draft_code_view: () => Promise.resolve(null), draft_full: () => Promise.resolve(null),
    draft_home: () => Promise.resolve(null),
  };
  const PCSTUB = window.PCSTUB = {
    W, SAID, PROVIDERS,
    rejectStart: new Set(), rejectPoll: new Set(), slowPolls: false, quitFails: false, sheetFails: null, chooseFails: null,
    picked: null, pickFails: null, // what Change Icon…'s panel answers
    // Calls of a Runner command, their arguments in order.
    calls: cmd => W.cmds.filter(c => c.cmd === cmd).map(c => c.args),
    // A server's `credits` block (the credits contract) for `plan`, with what's given changed.
    credits: (plan, o = {}) => {
      const d = new Date(), midnight = Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate() + 1);
      const base = plan === "pro"
        ? { left: 100, plan_left: 100, topup: 0, per: 100, every: "month", max: 200, renews_at: Date.now() + 20 * 86400000, new_app: { standard: 5, best: 20 }, best: true }
        : { left: 5, plan_left: 5, topup: 0, per: 5, every: "day", max: 30, renews_at: midnight, new_app: { standard: 5, best: 20 } };
      return Object.assign(base, o);
    },
    // A signed-in account (core `Summary`), with what's given changed. It carries
    // `credits` as the server does now, for its plan; `credits: {...}` changes parts
    // of that block, `credits: null` is a server from before credits.
    account: (o = {}) => {
      const a = Object.assign({ email: "ada@example.com", name: null, handle: null, plan: "free", past_due: false, cancels_at: null, left: { builds: { low: 3, high: 3 } }, pro_builds: null }, o);
      a.credits = o.credits === null ? null : PCSTUB.credits(a.plan, o.credits || {});
      return a;
    },
    signIn: (o = {}) => { W.session = PCSTUB.account(o); },
    firstRun: () => { W.configured = false; },
    // Put an answer in front of the world for `op` (`once`: the next one only).
    on: (op, fn, opts = {}) => { overrides.unshift({ op, fn, match: opts.match, once: !!opts.once }); },
    fail: (op, error, opts = {}) => PCSTUB.on(op, { error }, opts),
    // Hold `op`'s requests (those `match` says) until `release`.
    hold: (op, match, once) => { holds.push({ op, match, once }); },
    unhold: op => { for (let i = holds.length - 1; i >= 0; i--) if (holds[i].op === op) holds.splice(i, 1); },
    held: op => held.filter(j => j.req.op === op).map(j => j.req),
    // Lets held requests go (the oldest first, or those `match` says), answered as the world is now.
    release: (op, match) => {
      let n = 0;
      for (const j of held.slice()) if (j.req.op === op && (!match || match(j.req))) { held.splice(held.indexOf(j), 1); settle(j); n++; }
      return n;
    },
    polls: () => [...jobs.values()].map(j => j.polls),
    sent: op => W.log.filter(e => e.op === op).map(e => e.req),
    ops: () => W.log.map(e => e.op),
  };
  window.__TAURI_INTERNALS__ = Object.freeze({
    invoke: (cmd, args) => {
      W.cmds.push({ cmd, args: args || {} });
      const f = COMMANDS[cmd];
      if (!f) { W.problems.push("the Runner has no command called " + cmd); return Promise.reject("unknown command " + cmd); }
      return f(args || {});
    },
  });
})();
