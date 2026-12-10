// When the Helper fails: every request ends, nothing stays busy, nothing shows the wrong page.
const keyInUse = W => { PCSTUB.signIn(); W.keys.add("anthropic"); W.provider = "anthropic"; W.build_model = "claude-sonnet-5-5"; };

PC.test("robust", "a rejected poll settles as an error: nothing stays busy", keyInUse, async t => {
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click(document.querySelector('#opts > .opt[data-v="ov"]'));
  await t.wait(() => t.text("setGo") === "Done");
  PCSTUB.rejectPoll.add("connect");
  t.click("setGo");
  await t.until("the failure is said", () => t.text("cs") === "The Helper stopped answering.");
  t.ok("as a problem", t.$("cs").classList.contains("bad"));
  t.ok("the button works again", !t.$("setGo").disabled);
  t.ok("still on settings", t.vis("setup"));
  t.click("pBack");
  t.ok("and Back works (no switch left in flight)", t.vis("home") && !t.vis("setup"));
});

PC.test("robust", "a request that can't start settles too", W => PCSTUB.signIn(), async t => {
  PCSTUB.rejectStart.add("make");
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("says why", () => t.text("s") === "not allowed");
  t.ok("Build works again", !t.$("g").disabled);
  PCSTUB.rejectStart.delete("make");
  t.key("t", "Enter");
  await t.until("and builds once the Helper is back", () => t.W.cmds.some(c => c.cmd === "draft_show"));
});

PC.test("robust", "a failed sign-out keeps the account and says why", W => PCSTUB.signIn(), async t => {
  PCSTUB.fail("sign_out", "OpenVaffel couldn't forget the sign-in on this computer.");
  t.click("pill");
  await t.wait(() => t.vis("setup") && t.vis("acOut"));
  t.click("acOut");
  await t.until("says why", () => t.text("acHint") === "OpenVaffel couldn't forget the sign-in on this computer.");
  t.ok("as a problem", t.$("acHint").classList.contains("bad"));
  t.eq("still signed in", t.text("acNow"), "ada@example.com");
  t.ok("Sign out still there, and works again", t.vis("acOut") && !t.$("acOut").disabled);
  t.ok("no Sign in offered", !t.vis("acIn"));
  t.eq("the button is still Done", t.text("setGo"), "Done");
});

PC.test("robust", "Sign out is held while it runs", W => PCSTUB.signIn(), async t => {
  PCSTUB.hold("sign_out");
  t.click("pill");
  await t.wait(() => t.vis("setup") && t.vis("acOut"));
  t.click("acOut");
  t.click("acOut");
  await t.settle(100);
  t.eq("one request", t.count("sign_out"), 1);
  PCSTUB.release("sign_out");
  await t.until("then signed out", () => t.text("acNow") === "Not signed in");
});

PC.test("robust", "a settings hiccup never shows Home over Settings", W => { PCSTUB.firstRun(); W.badKeys.add("sk-ant-bad"); }, async t => {
  await t.wait(() => t.vis("setup"));
  PCSTUB.fail("settings", "The Helper stopped answering.");
  t.click(document.querySelector('#opts > .opt[data-v="key"]'));
  t.type("okKey", "sk-ant-bad");
  t.click("setGo");
  await t.until("the key's answer comes", () => /didn't accept/.test(t.text("okMsg")));
  await t.settle(100);
  t.ok("Settings stay", t.vis("setup"));
  t.ok("Home isn't shown over them", !t.vis("home"));
});

PC.test("robust", "settings that can't be read at the start: Try again", W => PCSTUB.fail("settings", "OpenVaffel couldn't get ready. Try again in a moment, or quit and reopen it.", { once: true }), async t => {
  await t.until("home says why", () => t.text("s").startsWith("OpenVaffel couldn't get ready."));
  t.ok("home, not a blank window", t.vis("home"));
  const again = t.$("s").querySelector(".link");
  t.ok("with Try again", again && again.textContent === "Try again");
  t.ok("Try again said once", t.text("s") === "OpenVaffel couldn't get ready. If this keeps happening, quit and reopen it. Try again", t.text("s"));
  t.key(again, "Enter");
  await t.until("Try again from the keyboard reads them", () => t.page("S") !== null);
  await t.until("the chip is drawn", () => t.text("pillText") === "Free · 3 builds to start, then 1 a day");
  await t.until("the message goes once the Helper answers", () => t.text("s") === "");
});

PC.test("robust", "the apps that can't be listed: Try again, then it goes by itself", W => PCSTUB.fail("list", "OpenVaffel couldn't get ready. Try again in a moment, or quit and reopen it.", { match: () => PCSTUB.sent("list").length <= 1 }), async t => {
  await t.until("says why", () => t.text("s").startsWith("OpenVaffel couldn't get ready.") && !!t.$("s").querySelector(".link"));
  await t.until("the next list (every 5 s) answers and the message goes", () => t.text("s") === "", 10000);
});

PC.test("robust", "a build's Try again stays when the list answers", W => PCSTUB.signIn(), async t => {
  PCSTUB.fail("account_summary", "Our AI can't be reached.");
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the build's failure, with Try again", () => t.text("s") === "Our AI can't be reached. Try again");
  window.__home();
  await t.wait(() => t.count("list") >= 3);
  await t.settle(100);
  t.eq("a list answering doesn't take it away", t.text("s"), "Our AI can't be reached. Try again");
});

PC.test("robust", "Restart that can't quit works again", W => { W.update = { updates: true, auto: true, ready: "0.1.2", page: "https://openvaffel.com/download/" }; PCSTUB.quitFails = true; }, async t => {
  await t.until("the update line", () => t.vis("upd") && t.text("updText") === "A new version is ready. Restart to update.");
  t.click("updGo");
  await t.until("it asks to install", () => t.count("update_install") === 1);
  await t.until("then says it couldn't restart", () => t.text("updText") === "OpenVaffel couldn't restart. Quit it and open it again to update.");
  t.ok("Restart works again", !t.$("updGo").disabled);
});

PC.test("robust", "answers that aren't ready at the first poll still come", W => { PCSTUB.signIn(); PCSTUB.slowPolls = true; }, async t => {
  t.type("t", "A budget");
  t.key("t", "Enter");
  await t.until("the build starts after polling again", () => t.W.cmds.some(c => c.cmd === "draft_show"), 25000);
  const polls = PCSTUB.polls();
  // (the last one or two may still be on their first poll)
  t.ok("requests were polled again before their answer", polls.filter(n => n >= 2).length >= polls.length - 2 && polls.length > 4, JSON.stringify(polls));
});
