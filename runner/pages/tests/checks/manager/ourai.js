// Our AI's dropdown: the account row, the Free and Pro plans, the one button.
const plan = v => document.querySelector(`#plans [data-plan="${v}"]`);
const openSettings = async t => { t.click("pill"); await t.wait(() => t.vis("setup")); await t.wait(() => t.count("account_summary") > 0 && PCSTUB.W.answered.some(a => a.op === "account_summary")); await t.settle(); };
const noBest = t => t.ok("no \"best model\" anywhere", !/best model/i.test(document.body.innerText), (document.body.innerText.match(/.{0,40}best model.{0,40}/i) || [""])[0]);

PC.test("ourai", "signed out: the row says so, and the button is Continue", null, async t => {
  t.eq("home's chip", t.text("pillText"), "Free · 5 credits a day");
  t.ok("only the chip and Gallery under the box", !document.getElementById("toOwn") && t.vis("toExplore"));
  await openSettings(t);
  t.ok("Our AI's dropdown", t.vis("detOv"));
  t.eq("the row", t.text("acNow"), "Not signed in");
  t.ok("no avatar", !t.vis("acAv"));
  t.eq("what signing in is for", t.text("ovLeft"), "To build with our AI.");
  t.ok("Sign in in the row", t.vis("acIn") && t.text("acIn") === "Sign in");
  t.ok("Create account in the row", t.vis("acNew") && t.text("acNew") === "Create account");
  t.ok("no Sign out", !t.vis("acOut"));
  t.eq("the button", t.text("setGo"), "Continue");
  t.ok("not gold", !t.$("setGo").classList.contains("gold"));
  t.eq("Free's words", t.text("planFree"), "5 credits a day");
  t.eq("Pro's name and price", t.text(plan("pro").querySelector("b")), "Pro · $15 a month");
  t.eq("Pro's words", t.text("planPro"), "100 credits a month");
  t.eq("Free is the plan shown", plan("free").getAttribute("aria-checked"), "true");
  noBest(t);
  t.click("setGo");
  await t.until("Continue opens the sign-in card", () => t.vis("signVeil"));
  t.eq("for a new account", t.text("svTitle"), "Create your account");
  t.ok("no own-key way out from Settings", !t.vis("svOwn"));
  t.click("svClose");
  t.click("acIn");
  await t.until("Sign in opens it too", () => t.vis("signVeil"));
  t.eq("worded for signing in", t.text("svTitle"), "Sign in");
  t.click("svClose");
  t.click("acNew");
  await t.wait(() => t.vis("signVeil"));
  t.eq("Create account is worded so", t.text("svTitle"), "Create your account");
  t.eq("nothing switched", t.count("connect"), 0);
});

PC.test("ourai", "signed in on Free: the email, Sign out, credits left", W => PCSTUB.signIn({ email: "ada@example.com", credits: { left: 4.3 } }), async t => {
  await t.until("home's chip counts credits", () => t.text("pillText") === "Our AI · Free · 4.3 credits left");
  await openSettings(t);
  t.eq("the row has the email", t.text("acNow"), "ada@example.com");
  t.ok("and an avatar with its first letter", t.vis("acAv") && t.text("acAv") === "A");
  t.ok("Sign out", t.vis("acOut") && t.text("acOut") === "Sign out");
  t.ok("no Sign in or Create account", !t.vis("acIn") && !t.vis("acNew"));
  t.ok("no signed-out line", !t.vis("ovLeft"));
  t.eq("Free says what's left", t.text("planFree"), "4.3 credits left · 5 more a day");
  t.eq("Pro still says what it gives", t.text("planPro"), "100 credits a month");
  t.eq("the button", t.text("setGo"), "Done");
  t.ok("Choose a name, with no handle yet", t.vis("acName"));
  noBest(t);
  t.click("setGo");
  await t.until("Done goes home (Our AI already in use)", () => t.vis("home"));
  t.eq("nothing to switch", t.count("connect"), 0);
});

PC.test("ourai", "one credit left reads in the singular", W => PCSTUB.signIn({ credits: { left: 1 } }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Free · 1 credit left");
  await openSettings(t);
  t.eq("the plan card", t.text("planFree"), "1 credit left · 5 more a day");
});

PC.test("ourai", "credits: one decimal below 10, whole from 10 up, never rounded up", W => PCSTUB.signIn({ credits: { left: 9.96 } }), async t => {
  await t.until("9.96 is 9.9", () => t.text("pillText") === "Our AI · Free · 9.9 credits left");
  for (const [n, want] of [[27.9, "27 credits"], [10, "10 credits"], [5, "5 credits"], [0.3, "0.3 credits"], [0, "0 credits"], [1.04, "1 credit"]])
    t.eq(n + " reads " + want, t.page("credits(" + n + ")"), want);
  t.ok("no range anywhere", !/\d+\s*[-–]\s*\d+/.test(document.body.innerText), (document.body.innerText.match(/.{0,30}\d+\s*[-–]\s*\d+.{0,30}/) || [""])[0]);
});

PC.test("ourai", "under one credit left says when more come", W => PCSTUB.signIn({ credits: { left: 0.4 } }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Free · 0.4 credits left");
  await openSettings(t);
  const next = t.page("nextFree()");
  t.ok("the next time is a clock time", /\d/.test(next), next);
  t.eq("the plan card", t.text("planFree"), "0.4 credits left · 5 more at " + next);
});

// A server that sends only `left`: the Helper answers every other part as null
// (core `Summary::view`), and the page fills in the plan's numbers.
const ONLY_LEFT = left => ({ left, plan_left: null, topup: null, per: null, every: null, max: null, renews_at: null, new_app: null, best: null });
PC.test("ourai", "only what's left known, on Free", W => PCSTUB.signIn({ credits: ONLY_LEFT(4.3) }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Free · 4.3 credits left");
  await openSettings(t);
  t.eq("the plan card", t.text("planFree"), "4.3 credits left · 5 more a day");
});

PC.test("ourai", "only what's left known, on Pro", W => PCSTUB.signIn({ plan: "pro", credits: ONLY_LEFT(40) }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Pro · 40 credits left");
  await openSettings(t);
  t.eq("the plan card", t.text("planPro"), "40 credits left · 100 more each month");
  t.click("setGo");
  await t.until("goes home", () => t.vis("home"));
  t.ok("on the standard model: with credits Pro builds on it too, never the best", !t.sent("connect").some(r => r.model === "openvaffel-best"));
});

// A server from before credits (`credits` missing): builds, as before.
PC.test("ourai", "older server: builds left today", W => PCSTUB.signIn({ credits: null, left: { builds: { low: 2, high: 2 } } }), async t => {
  await t.until("home's chip counts builds", () => t.text("pillText") === "Our AI · Free · 2 builds left today");
  await openSettings(t);
  t.eq("Free says what's left", t.text("planFree"), "2 builds left today");
  t.eq("Pro says what it gives now", t.text("planPro"), "100 credits a month");
});

PC.test("ourai", "older server: one build left reads in the singular", W => PCSTUB.signIn({ credits: null, left: { builds: { low: 1, high: 1 } } }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Free · 1 build left today");
  await openSettings(t);
  t.eq("the plan card", t.text("planFree"), "1 build left today");
});

PC.test("ourai", "older server: builds left are one number, never a range", W => PCSTUB.signIn({ credits: null, left: { builds: { low: 40, high: 50 } } }), async t => {
  await t.until("the chip says the sure number", () => t.text("pillText") === "Our AI · Free · 40 builds left today");
  await openSettings(t);
  t.eq("so does the plan card", t.text("planFree"), "40 builds left today");
  t.ok("no range anywhere", !/\d+\s*[-–]\s*\d+/.test(document.body.innerText), (document.body.innerText.match(/.{0,30}\d+\s*[-–]\s*\d+.{0,30}/) || [""])[0]);
});

PC.test("ourai", "older server: low unsure, the high number counts", W => PCSTUB.signIn({ credits: null, left: { builds: { low: 0, high: 2 } } }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Free · 2 builds left today");
});

PC.test("ourai", "older server: none left today says when the next one comes", W => PCSTUB.signIn({ credits: null, left: { builds: { low: 0, high: 0 } } }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · No free builds left today");
  await openSettings(t);
  const next = t.page("nextFree()");
  t.ok("the next time is a clock time", /\d/.test(next), next);
  t.eq("the plan card", t.text("planFree"), "None left today · next one at " + next);
});

PC.test("ourai", "a credits block without a number left counts as an older server", W => PCSTUB.signIn({ credits: { left: null } }), async t => {
  await t.until("the chip counts builds", () => t.text("pillText") === "Our AI · Free · 3 builds left today");
});

PC.test("ourai", "picking Pro turns the button gold: Get Pro opens the checkout", W => PCSTUB.signIn(), async t => {
  await openSettings(t);
  t.click(plan("pro"));
  t.eq("Pro is the one shown", plan("pro").getAttribute("aria-checked"), "true");
  t.eq("Free isn't", plan("free").getAttribute("aria-checked"), "false");
  t.ok("the button is gold", t.$("setGo").classList.contains("gold"));
  t.eq("and says Get Pro", t.text("setGo"), "Get Pro");
  t.click("setGo");
  await t.until("Get Pro asks for a checkout", () => t.count("pro_checkout") === 1);
  await t.until("and says where it is", () => t.text("cs") === "The checkout is open in your browser. Pro shows here once it's paid.");
  t.ok("still on settings", t.vis("setup"));
  t.eq("nothing switched", t.count("connect"), 0);
  t.click(plan("free"));
  t.ok("back on Free: not gold", !t.$("setGo").classList.contains("gold"));
  t.eq("and Done", t.text("setGo"), "Done");
  plan("free").focus();
  t.key(plan("free"), "ArrowDown");
  t.eq("arrows move to Pro", plan("pro").getAttribute("aria-checked"), "true");
  t.eq("focus with it", document.activeElement, plan("pro"));
  t.key(plan("pro"), "ArrowUp");
  t.eq("and back", plan("free").getAttribute("aria-checked"), "true");
  t.eq("the cards are unchanged by plan arrows", document.querySelector('#opts > .opt[data-v="ov"]').getAttribute("aria-checked"), "true");
});

PC.test("ourai", "a failed checkout says why", W => PCSTUB.signIn(), async t => {
  PCSTUB.fail("pro_checkout", "The checkout couldn't open.");
  await openSettings(t);
  t.click(plan("pro"));
  t.click("setGo");
  await t.until("the reason", () => t.text("cs") === "The checkout couldn't open.");
  t.ok("as a problem", t.$("cs").classList.contains("bad"));
});

const RENEWS = Date.UTC(2027, 0, 12, 12);
const short = ms => new Date(ms).toLocaleDateString([], { month: "short", day: "numeric" });
PC.test("ourai", "on Pro: credits left and when more come, Free can't be picked", W => PCSTUB.signIn({ plan: "pro", credits: { left: 82.7, renews_at: RENEWS } }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Pro · 82 credits left");
  await openSettings(t);
  t.eq("Pro is the plan", plan("pro").getAttribute("aria-checked"), "true");
  t.eq("Pro's card counts", t.text("planPro"), "82 credits left · 100 more on " + short(RENEWS));
  t.eq("Free's card says what it gives", t.text("planFree"), "5 credits a day");
  t.eq("Free is greyed", plan("free").getAttribute("aria-disabled"), "true");
  t.click(plan("free"));
  t.eq("and can't be picked", plan("pro").getAttribute("aria-checked"), "true");
  t.ok("the button isn't gold (Pro already)", !t.$("setGo").classList.contains("gold"));
  t.eq("it says Done", t.text("setGo"), "Done");
  noBest(t);
  t.click("setGo");
  await t.until("goes home", () => t.vis("home"));
  t.ok("Done on Pro keeps the standard model, as Free does, never the best", !t.sent("connect").some(r => r.model === "openvaffel-best"));
});

PC.test("ourai", "on Pro with the best model not to be had now, the standard one", W => { PCSTUB.signIn({ plan: "pro", credits: { left: 40, best: false } }); W.build_model = "openvaffel-best"; }, async t => {
  await openSettings(t);
  t.click("setGo");
  await t.until("Done switches to the standard model", () => t.sent("connect").some(r => r.model === "openvaffel"));
  t.ok("never the best", !t.sent("connect").some(r => r.model === "openvaffel-best"));
  await t.until("and goes home", () => t.vis("home"));
});

PC.test("ourai", "on Pro with no renewal date known: more each month", W => PCSTUB.signIn({ plan: "pro", credits: { left: 12, renews_at: null } }), async t => {
  await openSettings(t);
  t.eq("Pro's card", t.text("planPro"), "12 credits left · 100 more each month");
});

PC.test("ourai", "Pro never counts credits below none", W => PCSTUB.signIn({ plan: "pro", credits: { left: -2 } }), async t => {
  await t.until("the chip says 0", () => t.text("pillText") === "Our AI · Pro · 0 credits left");
  await openSettings(t);
  t.has("Pro's card says 0", t.text("planPro"), "0 credits left · ");
  t.ok("no negative number shown", !/-\s?\d/.test(document.body.innerText));
});

PC.test("ourai", "older server on Pro: what's left this month", W => PCSTUB.signIn({ plan: "pro", credits: null, left: { builds: { low: 12, high: 12 } }, pro_builds: { left: 12, of: 30 } }), async t => {
  await t.until("the chip", () => t.text("pillText") === "Our AI · Pro · 12 builds left this month");
  await openSettings(t);
  t.eq("Pro's card counts", t.text("planPro"), "12 of 30 builds left this month");
  t.click("setGo");
  await t.until("Done on Pro uses Pro's model", () => t.sent("connect").some(r => r.model === "openvaffel-best"));
});

PC.test("ourai", "older server: Pro never counts below none", W => PCSTUB.signIn({ plan: "pro", credits: null, left: { builds: { low: 0, high: 0 } }, pro_builds: { left: -2, of: 30 } }), async t => {
  await t.until("the chip says 0", () => t.text("pillText") === "Our AI · Pro · 0 builds left this month");
  await openSettings(t);
  t.eq("Pro's card says 0 of 30", t.text("planPro"), "0 of 30 builds left this month");
  t.ok("no negative number shown", !/-\s?\d/.test(document.body.innerText));
});

PC.test("ourai", "Pro from an older server counts from what's left", W => PCSTUB.signIn({ plan: "pro", credits: null, left: { builds: { low: 5, high: 5 } } }), async t => {
  await openSettings(t);
  t.eq("Pro's card", t.text("planPro"), "5 builds left this month");
});

PC.test("ourai", "signing out from the row", W => PCSTUB.signIn(), async t => {
  await openSettings(t);
  t.click("acOut");
  await t.until("asks to sign out", () => t.count("sign_out") === 1);
  await t.until("the row says signed out", () => t.text("acNow") === "Not signed in");
  t.ok("Sign in is back", t.vis("acIn") && t.vis("acNew"));
  t.ok("Sign out is gone", !t.vis("acOut"));
  t.eq("the button is Continue", t.text("setGo"), "Continue");
  t.eq("no note when the server heard", t.text("acHint"), "");
});

PC.test("ourai", "signed out only here: the note says so", W => PCSTUB.signIn(), async t => {
  PCSTUB.on("sign_out", () => { PCSTUB.W.session = null; return { ok: { signed_in: false, revoked: false, note: "Signed out on this computer. We couldn't reach OpenVaffel, so this sign-in stays valid there until it ends." } }; });
  await openSettings(t);
  t.click("acOut");
  await t.until("signed out", () => t.text("acNow") === "Not signed in");
  t.has("the note", t.text("acHint"), "Signed out on this computer.");
});

PC.test("ourai", "the account can't be reached: Try again", W => { PCSTUB.signIn(); PCSTUB.fail("account_summary", "couldn't reach OpenVaffel"); }, async t => {
  await openSettings(t);
  await t.until("the row says so", () => t.text("acNow") === "Our AI can't be reached right now.");
  t.ok("Try again in the row", t.vis("acRetry"));
  t.ok("no Sign in offered on an error", !t.vis("acIn"));
  PCSTUB.on("account_summary", () => ({ ok: { signed_in: true, account: PCSTUB.account(), left: "" } }));
  t.click("acRetry");
  await t.until("Try again asks again and shows the account", () => t.text("acNow") === "ada@example.com");
  t.ok("Try again goes", !t.vis("acRetry"));
});

PC.test("ourai", "an account known before stays shown when a later ask fails", W => PCSTUB.signIn(), async t => {
  PCSTUB.fail("account_summary", "couldn't reach OpenVaffel");
  await openSettings(t);
  t.eq("still the email", t.text("acNow"), "ada@example.com");
  t.ok("still Sign out", t.vis("acOut"));
});

PC.test("ourai", "only the newest account answer counts", W => PCSTUB.signIn({ email: "old@example.com" }), async t => {
  await t.wait(() => t.vis("home"));
  PCSTUB.hold("account_summary");
  t.click("pill");
  await t.wait(() => PCSTUB.held("account_summary").length === 1);
  t.click("pBack");
  t.click("pill");
  await t.wait(() => PCSTUB.held("account_summary").length === 2);
  PCSTUB.W.session.email = "new@example.com";
  const reqs = PCSTUB.held("account_summary");
  PCSTUB.release("account_summary", r => r === reqs[1]);
  await t.until("the newest answer shows", () => t.text("acNow") === "new@example.com");
  PCSTUB.W.session.email = "stale@example.com";
  PCSTUB.release("account_summary");
  await t.settle(150);
  t.eq("an older answer that comes later is let go", t.text("acNow"), "new@example.com");
});
