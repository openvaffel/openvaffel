// The words: no em dash, no ranges of builds, no "best model"; Windows says Start menu and PC.
// Every string the page holds now: its text (shown or not, scripts aside) and the
// attributes people read.
function copy() {
  const out = [], w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n; (n = w.nextNode());) if (!n.parentElement.closest("script,style")) out.push(n.nodeValue);
  for (const e of document.body.querySelectorAll("[placeholder],[title],[aria-label],[alt]"))
    for (const a of ["placeholder", "title", "aria-label", "alt"]) if (e.hasAttribute(a)) out.push(e.getAttribute(a));
  return out.join("\n");
}
const near = (s, re) => (s.match(new RegExp(".{0,40}" + re.source + ".{0,40}", re.flags)) || [""])[0];
function plain(t, where) {
  const c = copy();
  t.ok(where + ": no em dash", !c.includes("\u2014"), near(c, /\u2014/));
  t.ok(where + ": no range of builds (like 40-50)", !/\b\d+\s?[-–]\s?\d+\b/.test(c), near(c, /\b\d+\s?[-–]\s?\d+\b/));
  t.ok(where + ": no \"best model\"", !/best model/i.test(c), near(c, /best model/i));
}
const listing = id => ({ id, name: "App " + id, maker: "OpenVaffel", tagline: "", version: 1, sha256: "h", powers: [], installed: false, app: null });

PC.test("text", "plain words, signed out, through every sheet", W => { PCSTUB.firstRun(); W.gallery = [listing("a")]; W.shared["/x/s.openvaffel"] = { name: "S", made_with: "openvaffel-best", icon: "<svg/>", files: [], explore: null }; W.update = { updates: true, auto: true, failed: "0.1.2", page: "x" }; }, async t => {
  await t.until("the step happens", () => t.vis("setup"));
  plain(t, "the welcome");
  for (const v of ["key", "local"]) { t.click(document.querySelector(`#opts > .opt[data-v="${v}"]`)); await t.settle(100); plain(t, "the " + v + " card"); }
  t.type("okKey", "sk-or-1");
  plain(t, "a key typed");
  t.click(document.querySelector('#opts > .opt[data-v="ov"]'));
  t.click("setGo");
  await t.until("the step happens", () => t.vis("signVeil"));
  plain(t, "the sign-in card");
  t.type("siEmail", "a@b.c");
  t.click("siSend");
  await t.until("the step happens", () => t.vis("siCodeRow"));
  plain(t, "the code step");
  t.click("svClose");
  t.click("pBack");
  t.click("toExplore");
  await t.until("the step happens", () => document.querySelectorAll("#track .slide").length === 1);
  t.click(document.querySelector("#track .slide"));
  plain(t, "the Gallery and an app's sheet");
  t.click("pdClose");
  t.W.inbox.push("/x/s.openvaffel");
  await window.__shared();
  await t.until("the step happens", () => t.$("shName").value === "S");
  plain(t, "a shared app's sheet");
});

PC.test("text", "plain words, signed in on Pro, in credits", W => { PCSTUB.signIn({ plan: "pro", credits: { left: 82.7 } }); W.keys.add("anthropic"); }, async t => {
  await t.until("the step happens", () => t.text("pillText").startsWith("Our AI · Pro"));
  plain(t, "home on Pro");
  t.eq("whole credits from 10 up", t.text("pillText"), "Our AI · Pro · 82 credits left");
  t.click("pill");
  await t.until("the step happens", () => t.vis("setup") && t.text("acNow") === "ada@example.com");
  plain(t, "settings on Pro");
});

PC.test("text", "plain words, out of credits", W => PCSTUB.signIn({ credits: { left: 0.2 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the step happens", () => t.vis("outVeil"));
  plain(t, "the out sheet");
});

PC.test("text", "plain words, signed in, with uncertain counts", W => { PCSTUB.signIn({ plan: "pro", credits: null, left: { builds: { low: 40, high: 50 } }, pro_builds: { left: null, of: 30, best_left: 3, best_of: 10, next_model: "openvaffel-best" } }); W.keys.add("anthropic"); }, async t => {
  await t.until("the step happens", () => t.text("pillText").startsWith("Our AI · Pro"));
  plain(t, "home on Pro");
  t.eq("the sure number, once", t.text("pillText"), "Our AI · Pro · 40 builds left this month");
  t.click("pill");
  await t.until("the step happens", () => t.vis("setup") && t.text("acNow") === "ada@example.com");
  plain(t, "settings on Pro");
  t.click(document.querySelector('#opts > .opt[data-v="key"]'));
  t.click(document.querySelector("#cards .act"));
  plain(t, "the remove sheet");
});

PC.test("text", "on a Mac: Applications and this Mac", null, async t => {
  t.ok("no win class", !document.documentElement.classList.contains("win"));
  t.eq("where apps live", t.text("where"), "Apps live in your Applications folder. Their data stays on this Mac.");
  window.__home({ saved: "Notes" });
  t.eq("a saved app", t.text("s"), "Notes is in your Applications. It's opening now.");
});

PC.test("text", "on Windows: Start menu and PC", W => { window.PAGECHECK_WIN = true; PCSTUB.signIn(); W.gallery = [listing("a")]; W.shared["/x/n.openvaffel"] = { name: "Notes", made_with: null, icon: "<svg/>", files: [], explore: null }; }, async t => {
  t.ok("the bridge marks the page", document.documentElement.classList.contains("win"));
  t.eq("where apps live", t.text("where"), "Apps live in your Start menu. Their data stays on this PC.");
  window.__home({ saved: "Notes" });
  t.eq("a saved app", t.text("s"), "Notes is in your Start menu. It's opening now.");
  t.W.inbox.push("/x/n.openvaffel");
  PCSTUB.hold("share_install");
  await window.__shared();
  await t.until("the step happens", () => !t.$("shInstall").disabled);
  t.click("shInstall");
  t.eq("saving a shared app", t.text("shMsg"), "Adding it to your Start menu…");
  PCSTUB.release("share_install");
  await t.until("the step happens", () => !t.vis("shareVeil"));
  t.click("toExplore");
  await t.until("the step happens", () => document.querySelectorAll("#track .slide").length === 1);
  t.click(document.querySelector("#track .slide"));
  t.click("pdGet");
  await t.until("a Gallery app", () => t.text("pdMsg") === "App a is in your Start menu. It's opening now.");
  const c = copy();
  t.ok("never Applications", !/Applications/.test(c), near(c, /Applications/));
  t.ok("never Mac", !/\bMac\b/.test(c), near(c, /\bMac\b/));
});
