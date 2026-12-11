// The account in Our AI's dropdown: Manage on Pro's card (Paddle's portal), when Pro ends, and Delete account.
const plan = v => document.querySelector(`#plans [data-plan="${v}"]`);
const openSettings = async t => { t.click("pill"); await t.wait(() => t.vis("setup")); await t.wait(() => t.count("account_summary") > 0 && PCSTUB.W.answered.some(a => a.op === "account_summary")); await t.settle(); };
const RENEWS = Date.UTC(2027, 0, 12, 12);
const PRO = { plan: "pro", credits: { left: 82, renews_at: RENEWS } };
const ENDS = Date.UTC(2027, 0, 9, 12);
const CANCEL_FIRST = "Cancel Pro first: Manage, then Cancel subscription.";
const escape = t => t.key(document.activeElement || document.body, "Escape");

PC.test("account", "signed out: no Manage, no Delete account", null, async t => {
  await openSettings(t);
  t.ok("no Manage", !t.vis("planManage"));
  t.ok("no Delete account", !t.vis("acDel"));
});

PC.test("account", "on Free: Delete account, but no Manage", W => PCSTUB.signIn(), async t => {
  await openSettings(t);
  t.ok("no Manage on Pro's card", !t.vis("planManage"));
  t.ok("Delete account, at the foot", t.vis("acDel") && t.text("acDel") === "Delete account…");
  t.ok("after the plans", !!(t.$("plans").compareDocumentPosition(t.$("acDel")) & Node.DOCUMENT_POSITION_FOLLOWING));
  const probe = document.createElement("span"); probe.style.color = "var(--bad)"; document.body.append(probe);
  t.eq("red (the page's colour for danger)", getComputedStyle(t.$("acDel")).color, getComputedStyle(probe).color); probe.remove();
  const r = t.$("acDel").getBoundingClientRect(), d = t.$("detOv").getBoundingClientRect();
  t.ok("on the right", d.right - r.right < 40, d.right - r.right);
});

PC.test("account", "on Pro: Manage on Pro's card opens Paddle's page in the browser", W => PCSTUB.signIn(PRO), async t => {
  await openSettings(t);
  t.ok("Manage is shown", t.vis("planManage") && t.text("planManage") === "Manage");
  t.ok("inside Pro's card", plan("pro").contains(t.$("planManage")));
  t.ok("on its right side", t.$("planManage").getBoundingClientRect().left > plan("pro").querySelector(".tx").getBoundingClientRect().left + 100);
  t.ok("a real button (Tab and Enter reach it)", t.$("planManage").tagName === "BUTTON" && t.$("planManage").tabIndex === 0);
  const short = new Date(RENEWS).toLocaleDateString([], { month: "short", day: "numeric" });
  t.eq("Pro's card counts, and when more come while it renews", t.text("planPro"), "82 credits left · 100 more on " + short);
  t.click("planManage");
  await t.until("asks for the portal", () => t.count("billing_portal") === 1);
  await t.until("and says where it is", () => t.text("cs") === "Pro's billing page is open in your browser.");
  t.ok("not as a problem", !t.$("cs").classList.contains("bad"));
  t.eq("no checkout", t.count("pro_checkout"), 0);
  t.eq("Pro is still the plan", plan("pro").getAttribute("aria-checked"), "true");
  // Keys on Manage are Manage's: the card's arrows don't take focus away.
  t.$("planManage").focus();
  t.key("planManage", "ArrowUp");
  t.eq("focus stays on Manage", document.activeElement, t.$("planManage"));
  t.key("planManage", " ");
  t.eq("still Pro", plan("pro").getAttribute("aria-checked"), "true");
  t.eq("the message stays", t.text("cs"), "Pro's billing page is open in your browser.");
});

PC.test("account", "a portal that won't open says why", W => PCSTUB.signIn(PRO), async t => {
  PCSTUB.fail("billing_portal", "Pro's billing page couldn't be opened. Try again in a moment.");
  await openSettings(t);
  t.click("planManage");
  await t.until("the reason", () => t.text("cs") === "Pro's billing page couldn't be opened. Try again in a moment.");
  t.ok("as a problem", t.$("cs").classList.contains("bad"));
});

PC.test("account", "Pro set to cancel says when it ends", W => PCSTUB.signIn(Object.assign({}, PRO, { cancels_at: ENDS })), async t => {
  await openSettings(t);
  const day = t.page("dayWords")(ENDS);
  t.ok("the day is a month and a day", /January/.test(day) && /\b9\b/.test(day), day);
  t.eq("Pro's card: when it ends, not more to come", t.text("planPro"), "82 credits left · Pro ends on " + day);
  t.ok("Manage is still there", t.vis("planManage"));
});

PC.test("account", "older server: Pro set to cancel says when it ends", W => PCSTUB.signIn({ plan: "pro", credits: null, cancels_at: ENDS, left: { builds: { low: 12, high: 12 } }, pro_builds: { left: 12, of: 30 } }), async t => {
  await openSettings(t);
  const day = t.page("dayWords")(ENDS);
  t.eq("Pro's card", t.text("planPro"), "12 of 30 builds left this month · Pro ends on " + day);
});

PC.test("account", "Delete account asks first; Cancel and Escape change nothing", W => PCSTUB.signIn(), async t => {
  await openSettings(t);
  t.click("acDel");
  await t.until("the sheet", () => t.vis("delVeil"));
  t.eq("an alert dialog", t.$("delVeil").firstElementChild.getAttribute("role"), "alertdialog");
  t.eq("modal", t.$("delVeil").firstElementChild.getAttribute("aria-modal"), "true");
  t.eq("the question", t.text("delTitle"), "Delete your account?");
  t.eq("what goes and what stays", t.text("delSub"), "Your account, your name and your apps' place in the Gallery go. Apps on this computer stay.");
  t.eq("Cancel", t.text("delCancel"), "Cancel");
  t.ok("Delete account, as danger", t.text("delGo") === "Delete account" && t.$("delGo").classList.contains("danger"));
  t.ok("no Manage yet", !t.vis("delManage"));
  t.ok("no message yet", !t.vis("delMsg"));
  await t.until("focus on Cancel", () => document.activeElement === t.$("delCancel"));
  t.click("delCancel");
  t.ok("Cancel closes it", !t.vis("delVeil"));
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  escape(t);
  t.ok("Escape closes it", !t.vis("delVeil"));
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.click("delVeil");
  t.ok("so does a click outside", !t.vis("delVeil"));
  t.eq("nothing was deleted", t.count("delete_account"), 0);
  t.eq("still signed in", t.text("acNow"), "ada@example.com");
});

PC.test("account", "deleting signs out here and closes the sheet", W => PCSTUB.signIn(), async t => {
  await openSettings(t);
  const settingsBefore = t.count("settings");
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.click("delGo");
  await t.until("asks to delete", () => t.count("delete_account") === 1);
  await t.until("the sheet closes", () => !t.vis("delVeil"));
  await t.until("the row says signed out", () => t.text("acNow") === "Not signed in");
  t.ok("Sign in and Create account are back", t.vis("acIn") && t.vis("acNew"));
  t.ok("no Sign out, no Delete account", !t.vis("acOut") && !t.vis("acDel"));
  t.eq("the button is Continue", t.text("setGo"), "Continue");
  await t.until("the settings are asked again", () => t.count("settings") > settingsBefore);
  t.eq("no note", t.text("acHint"), "");
  t.eq("no sign-out asked (the server ended the account)", t.count("sign_out"), 0);
  t.eq("focus on Sign in", document.activeElement, t.$("acIn"));
});

PC.test("account", "while Pro renews: Cancel Pro first, with Manage; once cancelled, deleted", W => PCSTUB.signIn(PRO), async t => {
  await openSettings(t);
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.click("delGo");
  await t.until("the refusal", () => t.text("delMsg") === CANCEL_FIRST);
  t.ok("as a problem", t.$("delMsg").classList.contains("bad"));
  t.ok("the sheet stays", t.vis("delVeil"));
  t.ok("Manage in the sheet", t.vis("delManage") && t.text("delManage") === "Manage");
  t.eq("focus on Manage", document.activeElement, t.$("delManage"));
  t.eq("still signed in", t.text("acNow"), "ada@example.com");
  t.click("delManage");
  await t.until("Manage asks for the portal", () => t.count("billing_portal") === 1);
  await t.settle();
  t.eq("the refusal stays as it was", t.text("delMsg"), CANCEL_FIRST);
  // Cancelled on Paddle's page: Pro set to end, and now the account can go.
  PCSTUB.W.session.cancels_at = ENDS;
  t.click("delGo");
  await t.until("deleted", () => t.count("delete_account") === 2 && !t.vis("delVeil"));
  await t.until("signed out", () => t.text("acNow") === "Not signed in");
});

PC.test("account", "a failed delete says why and keeps the account", W => PCSTUB.signIn(), async t => {
  PCSTUB.fail("delete_account", "Couldn't reach OpenVaffel. Check the internet connection and try again.");
  await openSettings(t);
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.click("delGo");
  await t.until("the reason", () => t.text("delMsg") === "Couldn't reach OpenVaffel. Check the internet connection and try again.");
  t.ok("as a problem", t.$("delMsg").classList.contains("bad"));
  t.ok("no Manage for that", !t.vis("delManage"));
  t.ok("the sheet stays", t.vis("delVeil"));
  t.ok("the buttons work again", !t.$("delGo").disabled && !t.$("delCancel").disabled);
  t.eq("focus back on Delete account", document.activeElement, t.$("delGo"));
  await t.settle();
  t.eq("still signed in", t.text("acNow"), "ada@example.com");
  t.click("delCancel");
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.ok("opened again, the old message is gone", !t.vis("delMsg"));
});

PC.test("account", "while it deletes, the sheet can't be closed or asked twice", W => PCSTUB.signIn(), async t => {
  await openSettings(t);
  PCSTUB.hold("delete_account");
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.click("delGo");
  await t.wait(() => PCSTUB.held("delete_account").length === 1);
  t.ok("both buttons wait", t.$("delGo").disabled && t.$("delCancel").disabled);
  t.click("delGo");
  escape(t);
  t.click("delVeil");
  t.click("delCancel");
  t.ok("the sheet stays", t.vis("delVeil"));
  t.eq("one request", t.count("delete_account"), 1);
  PCSTUB.release("delete_account");
  await t.until("then it closes", () => !t.vis("delVeil"));
  await t.until("signed out", () => t.text("acNow") === "Not signed in");
});

PC.test("account", "a session that already ended: the sheet closes on a signed-out account", W => PCSTUB.signIn(), async t => {
  PCSTUB.on("delete_account", () => { PCSTUB.W.session = null; return { error: "Sign in to OpenVaffel to do this." }; });
  await openSettings(t);
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.click("delGo");
  await t.until("the sheet closes", () => !t.vis("delVeil"));
  await t.until("signed out", () => t.text("acNow") === "Not signed in");
  t.ok("no Delete account", !t.vis("acDel"));
});

PC.test("account", "an account answer from before the delete doesn't bring the account back", W => PCSTUB.signIn(), async t => {
  await openSettings(t);
  PCSTUB.hold("account_summary");
  window.dispatchEvent(new Event("focus"));
  await t.wait(() => PCSTUB.held("account_summary").length === 1);
  const before = JSON.parse(JSON.stringify(PCSTUB.W.session));
  t.click("acDel");
  await t.wait(() => t.vis("delVeil"));
  t.click("delGo");
  await t.until("signed out", () => t.text("acNow") === "Not signed in");
  PCSTUB.unhold("account_summary");
  // The held answer goes out as the world was when it was asked.
  PCSTUB.on("account_summary", () => ({ ok: { signed_in: true, account: before, left: "" } }), { once: true });
  PCSTUB.release("account_summary");
  await t.settle(150);
  t.eq("still signed out", t.text("acNow"), "Not signed in");
});

PC.test("account", "Pro set to end: Delete account says its paid time goes too", W => PCSTUB.signIn(Object.assign({}, PRO, { cancels_at: ENDS })), async t => {
  await openSettings(t);
  t.click("acDel");
  await t.until("the sheet", () => t.vis("delVeil"));
  const day = t.page("dayWords")(ENDS);
  t.eq("what goes, Pro's time included", t.text("delSub"), "Your account, your name and your apps' place in the Gallery go. Apps on this computer stay. Your Pro, paid until " + day + ", ends now too.");
});
