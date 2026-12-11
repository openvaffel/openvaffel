// The page checks' runner, inside the page (CONTRIBUTING.md says how to run them). Check files
// call `PC.test(area, name, setup, body)`; tools/pagecheck loads the built page
// once per check, fresh, with `window.PAGECHECK_PICK` naming it. `setup(W, stub)`
// runs before manager.html's script (the Helper's world as the page starts);
// `body(t)` runs once the page has started (the main window's last start-up
// request, `update_status`, answered; the column's first `talk_state`). Each `t.ok` is one check.
//
// Opened in a browser by hand (target/pagecheck/<page>.html#<check>),
// the hash picks the check and the results go to the console.
(() => {
  "use strict";
  // Offscreen, WebKit runs no animation frames: the page's few go on a timer.
  window.requestAnimationFrame = cb => setTimeout(() => cb(performance.now()), 16);
  window.cancelAnimationFrame = id => clearTimeout(id);

  const PC = window.PC = { tests: [], files: [], errors: [] };
  const ids = new Set();
  PC.test = (area, name, setup, body, opts) => {
    const id = area + "/" + name;
    if (ids.has(id)) PC.errors.push("two checks are called " + id);
    ids.add(id);
    PC.tests.push({ id, area, name, setup, body, opts: opts || {} });
  };
  PC.loaded = file => PC.files.push(file);

  // Anything the page throws or logs as an error fails the check it happens in.
  const said = [];
  addEventListener("error", e => said.push("error: " + (e.error && e.error.message || e.message || e) + (e.lineno ? " (line " + e.lineno + ")" : "")));
  addEventListener("unhandledrejection", e => said.push("unhandled rejection: " + (e.reason && e.reason.message || e.reason)));
  const ce = console.error;
  console.error = (...a) => { said.push("console.error: " + a.join(" ")); ce.apply(console, a); };

  const report = r => {
    PC.result = r;
    const h = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.pagecheck;
    if (h) h.postMessage(JSON.stringify(r));
    else console.log(JSON.stringify(r, null, 1));
    document.title = "PAGECHECK DONE";
  };

  const pick = () => window.PAGECHECK_PICK || decodeURIComponent(location.hash.slice(1));
  let chosen = null;
  // Before manager.html's script: the world for the check picked.
  PC.boot = () => {
    const id = pick();
    if (!id || id === "list") return;
    chosen = PC.tests.find(t => t.id === id) || null;
    if (!chosen) { PC.errors.push("no check called " + id); return; }
    try { if (chosen.setup) chosen.setup(PCSTUB.W, PCSTUB); } catch (e) { PC.errors.push("setup: " + (e.stack || e)); }
  };

  const sleep = ms => new Promise(r => setTimeout(r, ms));
  function makeT(checks) {
    const $ = id => typeof id === "string" ? document.getElementById(id) : id;
    const t = {
      W: PCSTUB.W, stub: PCSTUB, $,
      ok(name, cond, detail) { checks.push({ name, pass: !!cond, detail: cond ? "" : detail === undefined ? "" : String(detail) }); return !!cond; },
      eq(name, got, want) { return t.ok(name, got === want, "got " + JSON.stringify(got) + ", want " + JSON.stringify(want)); },
      has(name, text, part) { return t.ok(name, String(text).includes(part), JSON.stringify(text) + " lacks " + JSON.stringify(part)); },
      // Waits for `cond` (polled); a check that fails if it never comes.
      async until(name, cond, ms = 10000) {
        const end = Date.now() + ms;
        let v;
        while (!(v = safe(cond)) && Date.now() < end) await sleep(20);
        return t.ok(name, v, "not within " + ms + " ms");
      },
      // Waits for `cond` without counting it as a check (a step, not a claim).
      async wait(cond, ms = 10000) { const end = Date.now() + ms; while (!safe(cond) && Date.now() < end) await sleep(20); return !!safe(cond); },
      sleep,
      // Lets queued answers, polls and redraws run.
      settle: (ms = 60) => sleep(ms),
      vis: id => { const e = $(id); return !!(e && e.isConnected && e.getClientRects().length); },
      text: id => { const e = $(id); return e ? e.textContent.replace(/\s+/g, " ").trim() : null; },
      click: id => { const e = $(id); if (!e) throw new Error("nothing to click: " + id); e.click(); },
      key(id, key, o = {}) {
        const e = $(id);
        const ev = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, shiftKey: !!o.shift, metaKey: !!o.meta, isComposing: !!o.composing });
        if (o.keyCode !== undefined) Object.defineProperty(ev, "keyCode", { get: () => o.keyCode });
        e.dispatchEvent(ev);
        return ev;
      },
      type(id, text) { const e = $(id); e.focus(); e.value = text; e.dispatchEvent(new Event("input", { bubbles: true })); },
      sent: op => PCSTUB.sent(op),
      count: op => PCSTUB.sent(op).length,
      // Waits until `op` has been asked `n` times in all.
      sentN: (op, n, ms) => t.wait(() => PCSTUB.sent(op).length >= n, ms),
      bodyText: () => document.body.innerText,
      // The page's own top-level names (`S`, `A`, `nextFree`...), read where a check must.
      page: expr => (0, eval)(expr),
    };
    const safe = f => { try { return f(); } catch (e) { return false; } };
    return t;
  }

  async function run() {
    if (!chosen) {
      // A check file that didn't run to its end (it doesn't parse, or threw) is named.
      const missing = (PC.expected || []).filter(f => !PC.files.includes(f)).map(f => "checks/" + f + " didn't load (open the built page in Safari to see why)");
      return report({ type: "list", ids: PC.tests.map(x => x.id), files: PC.files, errors: PC.errors.concat(missing, said) });
    }
    const checks = [];
    const t = makeT(checks);
    // Started: the main window's last start-up request answered, or the column's first state.
    const started = PC.page === "talk" ? () => PCSTUB.W.cmds.some(c => c.cmd === "talk_state") : () => PCSTUB.W.answered.some(a => a.op === "update_status");
    const ready = await t.wait(() => started() || chosen.opts.noReady, 20000);
    if (!ready) checks.push({ name: "the page starts", pass: false, detail: "asked: " + PCSTUB.ops().concat(PCSTUB.W.cmds.map(c => c.cmd)).join(", ") });
    else {
      await t.settle(30);
      try { await chosen.body(t); await t.settle(80); } catch (e) { checks.push({ name: "the check ran to its end", pass: false, detail: e && e.stack ? e.message + "\n" + e.stack : String(e) }); }
    }
    for (const p of PCSTUB.W.problems) checks.push({ name: "only requests the Helper and Runner know", pass: false, detail: p });
    for (const e of PC.errors) checks.push({ name: "the check files load", pass: false, detail: e });
    const allowed = chosen.opts.allowErrors;
    for (const s of said) if (!(allowed && allowed.test(s))) checks.push({ name: "no script errors", pass: false, detail: s });
    report({ type: "result", id: chosen.id, checks, ops: PCSTUB.ops() });
  }
  addEventListener("DOMContentLoaded", () => setTimeout(run, 0));
})();
