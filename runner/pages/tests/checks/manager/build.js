// Building from home: the box, Enter, signing in or running out on the way.
const signedIn = W => PCSTUB.signIn();
const shown = () => PCSTUB.W.cmds.filter(c => c.cmd === "draft_show").map(c => c.args.id);

PC.test("build", "Enter builds; the box empties and the draft opens", signedIn, async t => {
  t.ok("Build is off while the box is empty", t.$("g").disabled);
  t.key("t", "Enter");
  t.type("t", "   ");
  t.key("t", "Enter");
  await t.settle();
  t.eq("nothing built from an empty box", t.count("make"), 0);
  t.type("t", "A packing list");
  t.ok("Build is on with words", !t.$("g").disabled);
  const e = t.key("t", "Enter");
  t.ok("Enter is the page's (no new line)", e.defaultPrevented);
  await t.until("it builds", () => t.count("make") === 1);
  t.eq("what's sent", JSON.stringify(t.sent("make")[0]), JSON.stringify({ op: "make", request: "A packing list", window: false }));
  const before = t.W.log.slice(0, t.W.log.findIndex(l => l.op === "make"));
  t.ok("the account was asked again just before", before.length && before[before.length - 1].op === "account_summary", before.map(l => l.op).join(" "));
  await t.until("the draft opens in place", () => shown().join() === "d1");
  t.eq("the box empties", t.$("t").value, "");
  await t.until("the shelf shows it being made", () => t.text("list").includes("A packing list") && t.text("list").includes("Planning"));
  t.eq("no message left", t.text("s"), "");
});

PC.test("build", "Shift+Enter is a new line; Cmd+Enter builds", signedIn, async t => {
  t.type("t", "Line one");
  const e = t.key("t", "Enter", { shift: true });
  t.ok("Shift+Enter is left to the box", !e.defaultPrevented);
  await t.settle();
  t.eq("no build", t.count("make"), 0);
  t.key("t", "Enter", { shift: true, meta: true });
  await t.until("Cmd+Shift+Enter builds", () => t.count("make") === 1);
});

PC.test("build", "confirming typed Japanese or Chinese never builds", signedIn, async t => {
  t.type("t", "にほんご");
  let e = t.key("t", "Enter", { composing: true });
  t.ok("Enter while composing is left alone", !e.defaultPrevented);
  e = t.key("t", "Enter", { keyCode: 229 });
  t.ok("Enter with the IME's key code too", !e.defaultPrevented);
  await t.settle(100);
  t.eq("no build", t.count("make"), 0);
  t.key("t", "Enter");
  await t.until("a plain Enter afterwards builds", () => t.count("make") === 1);
});

PC.test("build", "the Build button builds too", signedIn, async t => {
  t.type("t", "A timer");
  t.click("g");
  await t.until("it builds", () => t.count("make") === 1);
});

PC.test("build", "signed out: the sign-in card, then the build goes on", null, async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the sign-in card opens", () => t.vis("signVeil"));
  t.eq("for a new account", t.text("svTitle"), "Create your account");
  t.eq("what's free", t.text("svSub"), "Free gives you 5 credits a day. No card needed.");
  t.ok("your own key is offered instead", t.vis("svOwn"));
  t.eq("no build yet", t.count("make"), 0);
  await t.wait(() => t.vis("siMail"));
  t.type("siEmail", "ada@example.com");
  t.click("siSend");
  await t.wait(() => t.vis("siCodeRow"));
  t.type("siCode", "123456");
  await t.until("signed in, the card closes", () => !t.vis("signVeil"));
  t.ok("no name step on the way to a build", t.count("set_profile") === 0);
  await t.until("and the build goes on by itself", () => t.count("make") === 1);
  t.eq("with the words typed", t.sent("make")[0].request, "A budget");
});

PC.test("build", "closing the sign-in card drops the build", null, async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.wait(() => t.vis("signVeil"));
  t.click("svClose");
  t.ok("closed", !t.vis("signVeil"));
  t.eq("the words stay", t.$("t").value, "A budget");
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click("acIn");
  await t.wait(() => t.vis("siMail"));
  t.type("siEmail", "ada@example.com");
  t.click("siSend");
  await t.wait(() => t.vis("siCodeRow"));
  t.type("siCode", "123456");
  await t.wait(() => t.vis("siProf"));
  t.click("siLater");
  await t.wait(() => t.vis("home"));
  await t.settle(150);
  t.eq("signing in later doesn't build what was dropped", t.count("make"), 0);
});

PC.test("build", "Use your own AI key instead, from the sign-in card", null, async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.wait(() => t.vis("signVeil"));
  t.click("svOwn");
  await t.until("Settings with the key card", () => t.vis("setup") && t.vis("detKey"));
  t.ok("the card is gone", !t.vis("signVeil"));
  t.type("okKey", "sk-ant-good");
  t.click("setGo");
  await t.until("once the key works, the build goes on", () => t.count("make") === 1);
  t.eq("with the words typed", t.sent("make")[0].request, "A budget");
});

PC.test("build", "out of credits on Free: the out sheet", W => PCSTUB.signIn({ credits: { left: 0.4 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the out sheet opens", () => t.vis("outVeil"));
  t.eq("its title", t.text("ouTitle"), "No credits left");
  t.eq("when more come", t.text("ouWhen"), "You get 5 more at " + t.page("nextFree()") + ".");
  t.ok("Get Pro", t.vis("ouPro") && t.text("ouPro") === "Get Pro · $15 a month");
  t.eq("what Pro gives", t.text(t.$("ouPro").nextElementSibling), "100 credits a month.");
  t.ok("your own key and this computer", t.vis("ouKey") && t.vis("ouLocal"));
  t.eq("their words", t.text("ouKey") + " / " + t.text("ouLocal"), "Use your own AI key / Use AI on this computer");
  t.eq("Wait for tomorrow", t.text("ouWait"), "Wait for tomorrow");
  t.eq("no build", t.count("make"), 0);
  t.click("ouPro");
  await t.until("Get Pro opens the checkout", () => t.count("pro_checkout") === 1);
  await t.until("and says so", () => t.text("ouMsg") === "The checkout is open in your browser. Pro shows here once it's paid.");
  t.W.session.plan = "pro"; t.W.session.credits = PCSTUB.credits("pro");
  window.dispatchEvent(new Event("focus"));
  await t.until("back with credits, the sheet closes", () => !t.vis("outVeil"));
  await t.until("and the build goes on", () => t.count("make") === 1);
});

PC.test("build", "one credit is enough to build", W => PCSTUB.signIn({ credits: { left: 1 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("it builds", () => t.count("make") === 1);
  t.ok("no out sheet", !t.vis("outVeil"));
});

PC.test("build", "Wait for tomorrow drops the build", W => PCSTUB.signIn({ credits: { left: 0 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.wait(() => t.vis("outVeil"));
  t.click("ouWait");
  t.ok("the sheet closes", !t.vis("outVeil"));
  t.W.session.credits.left = 5;
  window.dispatchEvent(new Event("focus"));
  await t.settle(150);
  t.eq("nothing built", t.count("make"), 0);
});

PC.test("build", "out of credits on Pro: when more come, no Get Pro", W => PCSTUB.signIn({ plan: "pro", credits: { left: 0.8, renews_at: Date.now() + 5 * 86400000 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the out sheet opens", () => t.vis("outVeil"));
  t.eq("its title", t.text("ouTitle"), "No credits left");
  const back = t.page("dayWords")(t.W.session.credits.renews_at);
  t.eq("when more come", t.text("ouWhen"), "You get 100 more on " + back + ".");
  t.ok("no Get Pro", !t.vis("ouPro"));
  t.eq("Not now", t.text("ouWait"), "Not now");
});

// A server from before credits: builds, as before.
PC.test("build", "older server: out of free builds", W => PCSTUB.signIn({ credits: null, left: { builds: { low: 0, high: 0 } } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the out sheet opens", () => t.vis("outVeil"));
  t.eq("its title", t.text("ouTitle"), "No free builds left today");
  t.eq("when the next comes", t.text("ouWhen"), "Your next free build is ready at " + t.page("nextFree()") + ".");
  t.eq("no build", t.count("make"), 0);
  t.W.session.left.builds = { low: 30, high: 30 }; t.W.session.plan = "pro";
  window.dispatchEvent(new Event("focus"));
  await t.until("back with builds, the sheet closes", () => !t.vis("outVeil"));
  await t.until("and the build goes on", () => t.count("make") === 1);
});

PC.test("build", "older server: out of Pro builds, when they come back", W => PCSTUB.signIn({ plan: "pro", credits: null, left: { builds: { low: 0, high: 0 } }, pro_builds: { left: 0, of: 30, period_end: Date.now() + 5 * 86400000 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the out sheet opens", () => t.vis("outVeil"));
  t.eq("its title", t.text("ouTitle"), "No Pro builds left this month");
  const back = new Date(t.W.session.pro_builds.period_end).toLocaleDateString([], { month: "long", day: "numeric" });
  t.eq("when they come back", t.text("ouWhen"), "They come back on " + back + ".");
  t.ok("no Get Pro", !t.vis("ouPro"));
});

PC.test("build", "words typed while a build starts are kept", signedIn, async t => {
  PCSTUB.hold("make");
  t.type("t", "First idea");
  t.key("t", "Enter");
  await t.wait(() => PCSTUB.held("make").length === 1);
  t.ok("Build is held meanwhile", t.$("g").disabled);
  t.type("t", "Second idea");
  t.key("t", "Enter");
  await t.settle();
  t.eq("no second build meanwhile", t.count("make"), 1);
  PCSTUB.release("make");
  await t.until("the first draft opens", () => shown().length === 1);
  await t.settle();
  t.eq("the new words stay in the box", t.$("t").value, "Second idea");
  t.ok("Build works again", !t.$("g").disabled);
});

PC.test("build", "a build that can't start says why and keeps the words", signedIn, async t => {
  PCSTUB.fail("make", "The Helper couldn't start a build.");
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("says why", () => t.text("s") === "The Helper couldn't start a build.");
  t.ok("as a problem", t.$("s").classList.contains("bad"));
  t.eq("the words stay", t.$("t").value, "A budget");
  t.ok("Build works again", !t.$("g").disabled);
});

PC.test("build", "a key that went away: set it up again, then the build", W => { W.provider = "anthropic"; W.build_model = "claude-sonnet-5-5"; }, async t => {
  t.eq("the chip", t.text("pillText"), "Your Anthropic key · needs a key");
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("Settings with the key card", () => t.vis("setup") && t.vis("detKey"));
  t.has("Anthropic, ready to paste", t.text("okWho"), "Anthropic key");
  t.type("okKey", "sk-ant-good");
  t.click("setGo");
  await t.until("then the build", () => t.count("make") === 1);
});

PC.test("build", "the shelf: ideas when empty, tiles once there are apps", W => { PCSTUB.signIn(); }, async t => {
  t.ok("ideas on an empty shelf", t.vis("ideas") && !t.vis("shelf"));
  const idea = document.querySelector("#ideas .idea");
  t.key(idea, "Enter");
  t.eq("an idea fills the box (from the keyboard too)", t.$("t").value, idea.textContent + ". ");
  t.W.apps = [1, 2, 3, 4, 5, 6].map(i => ({ id: "a" + i, name: "App " + i, created: i, icon: null }));
  t.W.drafts = [{ id: "d9", request: "A clock", name: "Clock", phase: "building", part: 2, parts: 3 }];
  window.__home({ saved: "App 6" });
  await t.until("the shelf", () => t.vis("shelf") && !t.vis("ideas"));
  t.eq("what home says about a saved app", t.text("s"), "App 6 is in your Applications. It's opening now.");
  t.has("the draft first, with its step", t.text(document.querySelector("#list .app")), "ClockStep 2 of 3");
  t.ok("Show all for more than a row", t.vis("all") && t.text("all") === "Show all 7");
  t.click("all");
  t.eq("then Show less", t.text("all"), "Show less");
  t.click([...document.querySelectorAll("#list .app")].find(a => a.textContent.startsWith("App 6")));
  await t.until("a tile opens its app", () => t.sent("open").some(r => r.app === "a6"));
});

PC.test("build", "Escape closes the sign-in card, like its close", null, async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.wait(() => t.vis("signVeil"));
  t.key(document.activeElement, "Escape");
  t.ok("closed", !t.vis("signVeil"));
  t.eq("the words stay", t.$("t").value, "A budget");
});

PC.test("build", "out of credits with Pro set to end: no promise more come", W => PCSTUB.signIn({ plan: "pro", cancels_at: Date.UTC(2027, 0, 9, 12), credits: { left: 0 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the out sheet opens", () => t.vis("outVeil"));
  const day = t.page("dayWords")(Date.UTC(2027, 0, 9, 12));
  t.eq("when Pro ends, and what's after", t.text("ouWhen"), "Pro ends on " + day + ". After that, Free gives you 5 credits a day.");
});

PC.test("build", "older server: out of Pro builds with Pro set to end", W => PCSTUB.signIn({ plan: "pro", cancels_at: Date.UTC(2027, 0, 9, 12), credits: null, left: { builds: { low: 0, high: 0 } }, pro_builds: { left: 0, of: 30, period_end: Date.now() + 5 * 86400000 } }), async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the out sheet opens", () => t.vis("outVeil"));
  const day = t.page("dayWords")(Date.UTC(2027, 0, 9, 12));
  t.eq("when Pro ends, and what's after", t.text("ouWhen"), "Pro ends on " + day + ". After that, Free gives you 1 build a day.");
});
