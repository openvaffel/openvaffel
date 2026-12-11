// talk.html, the column beside an app being made: the Share button in the bar.
// Disabled while the app is built; a finished draft is saved first (Save and
// Share); a saved one goes straight to the share sheet under the button.
const making = phase => ({ phase, name: "Tea", started: 1000, now: 2000, plan: { summary: "A timer", parts: ["Timer", "Sounds"] }, part: 1 });
const draft = (phase, o = {}) => Object.assign({ mode: "making", name: "Tea", home: true, shown: true, story: [], moved: null, pending: false,
  rounds: [], rounds_size: 0, icon: null, first: "a tea timer", first_ended: null, prefill: null, making: making(phase) }, o);
const SAVED = { id: "tea-timer", app: "/Applications/Tea Timer.app" };
const btn = () => document.getElementById("tbShare");
// talk.html asks for its state every 400 ms: a change shows within a round or two.
const become = async (t, state, cond, what) => { t.W.talk = state; return t.until(what, cond, 3000); };
const asks = () => PCSTUB.calls("talk_ask");

PC.test("talkshare", "the button sits in the bar's tools, named Share", W => { W.talk = draft("done"); }, async t => {
  await t.until("the tools show", () => t.vis("tools"));
  t.ok("it's there", !!btn() && btn().closest("#tools"));
  t.eq("after Fill the window", btn().previousElementSibling.id, "tbFull");
  t.eq("before Save as App", btn().nextElementSibling.id, "tbSave");
  t.eq("named Share", btn().getAttribute("aria-label"), "Share");
  t.eq("titled Share", btn().title, "Share");
});

PC.test("talkshare", "while the app is built it waits, and says when it can be shared", W => { W.talk = draft("building"); }, async t => {
  await t.until("the tools show over a draft being built", () => t.vis("tools"));
  await t.until("disabled while building", () => btn().disabled);
  t.eq("its title says when", btn().title, "It can be shared once it's ready");
  t.eq("so does its name", btn().getAttribute("aria-label"), "It can be shared once it's ready");
  t.click(btn());
  await t.settle(100);
  t.ok("a click does nothing", asks().length === 0 && t.count("share_export") === 0);
  await become(t, draft("failed"), () => btn().disabled && btn().title === "It can be shared once it's ready", "disabled when the build failed");
  await become(t, draft("stopped"), () => btn().disabled, "disabled when it was stopped");
});

PC.test("talkshare", "a finished draft: Save as App's card, as Save and Share", W => { W.talk = draft("done"); }, async t => {
  await t.until("enabled once the draft is done", () => !btn().disabled && btn().title === "Share");
  t.click(btn());
  await t.until("it asks to save, with share", () => asks().length === 1);
  t.eq("save and share", JSON.stringify(asks()[0]), JSON.stringify({ save: true, share: true }));
  t.ok("nothing shared before it's saved", t.count("share_export") === 0 && PCSTUB.calls("share_sheet").length === 0);
  window.__oaChose(true, "Tea Timer", true);
  await t.until("the save carries the share flag", () => PCSTUB.calls("talk_choose").length === 1);
  t.eq("what's sent", JSON.stringify(PCSTUB.calls("talk_choose")[0]), JSON.stringify({ save: true, name: "Tea Timer", share: true }));
  await t.until("disabled while it saves", () => btn().disabled);
});

PC.test("talkshare", "Save as App on its own doesn't share", W => { W.talk = draft("done"); }, async t => {
  await t.until("ready", () => !btn().disabled);
  t.click("tbSave");
  await t.until("Save as App asks to save", () => asks().length === 1);
  t.eq("without share", JSON.stringify(asks()[0]), JSON.stringify({ save: true, share: false }));
});

PC.test("talkshare", "a save that fails says so", W => { W.talk = draft("done"); PCSTUB.chooseFails = "the app's name is taken"; }, async t => {
  await t.until("ready", () => !btn().disabled);
  window.__oaChose(true, "Tea Timer", true);
  await t.until("says it wasn't saved", () => t.text("hint") === "It wasn't saved. The app's name is taken");
  t.ok("as a problem", t.$("hint").classList.contains("bad"));
  await t.until("and Share works again", () => !btn().disabled);
});

PC.test("talkshare", "saved: the share sheet for the app it became, under the button", W => { W.talk = draft("done", { moved: SAVED }); }, async t => {
  await t.until("enabled once saved", () => !btn().disabled && btn().title === "Share");
  t.click(btn());
  await t.until("it exports the saved app", () => t.count("share_export") === 1);
  t.eq("the Runner names the app, not the page", t.sent("share_export")[0].app, "tea-timer");
  await t.until("then the sheet", () => PCSTUB.calls("share_sheet").length === 1);
  const a = PCSTUB.calls("share_sheet")[0], b = btn().getBoundingClientRect();
  t.eq("with the exported file", a.file, "/sharing/1/Tea.vaffel");
  t.ok("anchored on the button", a.rect.w > 0 && a.rect.h > 0 && Math.abs(a.rect.x - b.left) < 1 && Math.abs(a.rect.y - b.top) < 1 && Math.abs(a.rect.w - b.width) < 1, JSON.stringify(a.rect));
  t.eq("a saved app isn't asked about again", asks().length, 0);
  t.ok("nothing said", !t.$("hint").classList.contains("bad"));
});

PC.test("talkshare", "Share is held while it shares", W => { W.talk = draft("done", { moved: SAVED }); }, async t => {
  await t.until("ready", () => !btn().disabled);
  PCSTUB.hold("share_export");
  t.click(btn());
  await t.until("held while sharing", () => btn().disabled);
  t.click(btn());
  await t.settle(100);
  t.eq("one export", t.count("share_export"), 1);
  PCSTUB.release("share_export");
  await t.until("free again after", () => !btn().disabled);
});

PC.test("talkshare", "on Windows the file is shown in File Explorer: no sheet", W => { W.win = true; W.talk = draft("done", { moved: SAVED }); }, async t => {
  await t.until("ready", () => !btn().disabled);
  t.click(btn());
  await t.until("exported", () => t.count("share_export") === 1);
  await t.settle(150);
  t.eq("no sheet", PCSTUB.calls("share_sheet").length, 0);
});

PC.test("talkshare", "an error is said on the column's line", W => { W.talk = draft("done", { moved: SAVED }); PCSTUB.fail("share_export", "no app called tea-timer"); }, async t => {
  await t.until("ready", () => !btn().disabled);
  t.click(btn());
  await t.until("the error shows", () => t.text("hint") === "Couldn't share Tea. No app called tea-timer");
  t.ok("as a problem", t.$("hint").classList.contains("bad"));
  t.ok("no em dash", !/—/.test(btn().title + t.text("hint")));
  t.ok("the button works again", !btn().disabled);
});

PC.test("talkshare", "a sheet that can't open is said too", W => { W.talk = draft("done", { moved: SAVED }); PCSTUB.sheetFails = "not allowed"; }, async t => {
  await t.until("ready", () => !btn().disabled);
  t.click(btn());
  await t.until("the error shows", () => t.text("hint") === "Couldn't share Tea. Not allowed");
});

PC.test("talkshare", "thrown away: nothing to share", W => { W.talk = draft("done", { moved: { discarded: true } }); }, async t => {
  await t.until("disabled once discarded", () => btn().disabled);
  t.click(btn());
  await t.settle(100);
  t.ok("a click does nothing", asks().length === 0 && t.count("share_export") === 0);
});

PC.test("talkshare", "after Save and Share the saved app shares itself: the bar doesn't open a second sheet", W => { W.talk = draft("done"); }, async t => {
  await t.until("ready", () => !btn().disabled);
  SAVED_SHARE_HOLD = 2500;
  t.click(btn());
  await t.until("it asks to save, with share", () => asks().length === 1);
  window.__oaChose(true, "Tea Timer", true);
  await t.until("saved", () => PCSTUB.calls("talk_choose").length === 1);
  await become(t, draft("done", { moved: SAVED }), () => true, "it became Tea Timer");
  await t.settle(900);
  t.click(btn());
  await t.settle(300);
  t.ok("no second export or sheet", t.count("share_export") === 0 && PCSTUB.calls("share_sheet").length === 0);
  // A while later (its own sheet closed, or it couldn't open), the bar shares again.
  await t.until("Share comes back", () => !btn().disabled, 6000);
  t.click(btn());
  await t.until("the sheet opens", () => PCSTUB.calls("share_sheet").length === 1);
});

PC.test("talkshare", "a plain Save as App, then Share: the sheet opens", W => { W.talk = draft("done"); }, async t => {
  await t.until("ready", () => !btn().disabled);
  t.click("tbSave");
  await t.until("asked", () => asks().length === 1);
  window.__oaChose(true, "Tea Timer", false);
  await t.until("saved", () => PCSTUB.calls("talk_choose").length === 1);
  await become(t, draft("done", { moved: SAVED }), () => !btn().disabled && btn().title === "Share", "saved, Share ready");
  t.click(btn());
  await t.until("the sheet opens", () => PCSTUB.calls("share_sheet").length === 1);
});

PC.test("talkshare", "Share's save card closed, then saved from the menu: Share still works", W => { W.talk = draft("done"); }, async t => {
  await t.until("ready", () => !btn().disabled);
  t.click(btn());
  await t.until("it asks to save, with share", () => asks().length === 1);
  // The card is closed; later the app is saved from Save as App in the menu bar.
  window.__oaChose(true, "Tea Timer", false);
  await t.until("saved", () => PCSTUB.calls("talk_choose").length === 1);
  await become(t, draft("done", { moved: SAVED }), () => !btn().disabled && btn().title === "Share", "saved, Share ready");
  t.click(btn());
  await t.until("the sheet opens", () => PCSTUB.calls("share_sheet").length === 1);
});

// A saved app's own column (not a draft): Share sits beside Hide.
const saved = () => draft("done", { mode: "app", making: null, name: "Earth and Moon" });
const hd = () => document.getElementById("hdShare");

PC.test("talkshare", "a saved app's column: Share left of Hide, opening the sheet under it", W => { W.talk = saved(); }, async t => {
  await t.until("Share shows", () => !hd().hidden);
  t.eq("just before Hide", hd().nextElementSibling.id, "close");
  t.eq("named Share", hd().getAttribute("aria-label"), "Share");
  t.click(hd());
  await t.until("the sheet is asked for", () => PCSTUB.calls("share_this_app").length === 1);
  const r = PCSTUB.calls("share_this_app")[0].rect, b = hd().getBoundingClientRect();
  t.ok("at the button", Math.abs(r.x - b.left) < 1 && Math.abs(r.y - b.top) < 1);
  t.ok("nothing from OpenVaffel's window", t.count("share_export") === 0 && PCSTUB.calls("share_sheet").length === 0);
  t.key(hd(), "Enter");
  await t.until("and from the keyboard", () => PCSTUB.calls("share_this_app").length === 2);
});

PC.test("talkshare", "a draft's column has no Share beside Hide", W => { W.talk = draft("done"); }, async t => {
  await t.until("the tools show", () => t.vis("tools"));
  t.ok("hidden", hd().hidden);
});

PC.test("talkshare", "a saved app's sheet that can't open says so", W => { W.talk = saved(); PCSTUB.sheetFails = "OpenVaffel isn't where it was. Open it once, then try again."; }, async t => {
  await t.until("Share shows", () => !hd().hidden);
  t.click(hd());
  await t.until("says why", () => t.text("hint").startsWith("Couldn't share Earth and Moon."));
});

PC.test("talkshare", "the cost line names a model by its name, not its id", W => { W.talk = draft("done"); }, async t => {
  const name = t.page("modelName");
  t.eq("ours", name("openvaffel"), "OpenVaffel's model");
  t.eq("from OpenRouter", ["openai/gpt-6.2-sol", "deepseek/deepseek-v4.1-flash", "z-ai/glm-5.3"].map(name).join(" | "), "GPT-6.2 Sol | DeepSeek V4.1 Flash | GLM 5.3");
  t.eq("the line", t.page("costLine")("openai/gpt-6.2-sol", 3, 0.444), "GPT-6.2 Sol · 3 min · $0.44");
});
