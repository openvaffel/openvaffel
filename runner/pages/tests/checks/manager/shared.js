// A shared app someone sent: its sheet, only ever about its own file.
const peek = (name, o = {}) => Object.assign({ name, made_with: "claude-sonnet-5-5", icon: "<svg xmlns='http://www.w3.org/2000/svg'/>", files: [{ name: "index.html", text: "<p>" + name + "</p>" }, { name: "app.js", text: "// " + name }], explore: null }, o);
const send = (t, ...files) => { t.W.inbox.push(...files); return window.__shared(); };

PC.test("shared", "Save waits for the file's details", W => { W.session = PCSTUB.account(); W.shared["/x/notes.openvaffel"] = peek("Notes"); }, async t => {
  PCSTUB.hold("share_peek");
  await send(t, "/x/notes.openvaffel");
  t.ok("the sheet opens", t.vis("shareVeil"));
  t.ok("Save as App is held", t.$("shInstall").disabled);
  t.eq("no name yet", t.$("shName").value, "");
  t.click("shInstall");
  t.eq("pressing it does nothing", t.count("share_install"), 0);
  PCSTUB.release("share_peek");
  await t.until("the name comes", () => t.$("shName").value === "Notes");
  t.eq("who made it", t.text("shFrom"), "Made with Claude Sonnet 5.5");
  t.ok("Save works now", !t.$("shInstall").disabled);
  t.ok("code hidden at first", !t.vis("shCode"));
  t.click("shShow");
  t.ok("Show code shows it", t.vis("shCode"));
  t.eq("the first file", t.text("shSrc"), "<p>Notes</p>");
  t.eq("Hide code", t.text("shShow"), "Hide code");
  t.key(t.$("shTabs").children[1], "Enter");
  t.eq("a tab from the keyboard shows its file", t.text("shSrc"), "// Notes");
  t.type("shName", "My notes");
  t.click("shInstall");
  await t.until("Save asks with the name typed", () => t.count("share_install") === 1);
  t.eq("what's sent", JSON.stringify(t.sent("share_install")[0]), JSON.stringify({ op: "share_install", file: "/x/notes.openvaffel", name: "My notes" }));
  await t.until("then the sheet closes", () => !t.vis("shareVeil"));
});

PC.test("shared", "a late answer for an earlier file never paints over this one", W => { W.session = PCSTUB.account(); W.shared["/x/a.openvaffel"] = peek("Alpha"); W.shared["/x/b.openvaffel"] = peek("Beta", { made_with: null }); }, async t => {
  PCSTUB.hold("share_peek");
  await send(t, "/x/a.openvaffel", "/x/b.openvaffel");
  await t.wait(() => PCSTUB.held("share_peek").length === 1);
  t.click("shCancel");
  await t.until("Cancel goes on to the next file", () => PCSTUB.held("share_peek").length === 2);
  PCSTUB.release("share_peek", r => r.file === "/x/a.openvaffel");
  await t.settle(120);
  t.eq("the first file's late answer shows nothing", t.$("shName").value, "");
  t.ok("nor lets Save go", t.$("shInstall").disabled);
  PCSTUB.release("share_peek", r => r.file === "/x/b.openvaffel");
  await t.until("this file's answer shows", () => t.$("shName").value === "Beta");
  t.eq("a file that doesn't say", t.text("shFrom"), "A shared app");
  t.click("shInstall");
  await t.until("Save is for this file", () => t.count("share_install") === 1);
  t.eq("this file", t.sent("share_install")[0].file, "/x/b.openvaffel");
});

PC.test("shared", "a file that can't be read can't be saved", W => { W.session = PCSTUB.account(); }, async t => {
  await send(t, "/x/broken.openvaffel");
  await t.until("says so", () => t.$("shName").value === "Can't open this file");
  t.eq("why", t.text("shMsg"), "That file isn't an app shared from OpenVaffel.");
  t.ok("Save stays off", t.$("shInstall").disabled);
  t.click("shCancel");
  t.ok("Cancel closes it", !t.vis("shareVeil"));
});

PC.test("shared", "a save that fails says why and can be tried again", W => { W.session = PCSTUB.account(); W.shared["/x/n.openvaffel"] = peek("Notes"); }, async t => {
  PCSTUB.fail("share_install", "There's no room on this disk.", { once: true });
  await send(t, "/x/n.openvaffel");
  await t.wait(() => !t.$("shInstall").disabled);
  t.click("shInstall");
  await t.until("why", () => t.text("shMsg") === "There's no room on this disk.");
  t.ok("Save works again", !t.$("shInstall").disabled);
  t.click("shInstall");
  await t.until("the second try saves", () => !t.vis("shareVeil"));
});

PC.test("shared", "made with our best model says only our model", W => { W.session = PCSTUB.account(); W.shared["/x/p.openvaffel"] = peek("Pro app", { made_with: "openvaffel-best" }); }, async t => {
  await send(t, "/x/p.openvaffel");
  await t.wait(() => t.$("shName").value === "Pro app");
  t.ok("no \"best model\"", !/best model/i.test(t.text("shFrom")), t.text("shFrom"));
  t.has("our model", t.text("shFrom"), "OpenVaffel");
});

PC.test("shared", "saving needs an account: sign in in the sheet, then it saves by itself", W => { W.shared["/x/notes.openvaffel"] = peek("Notes"); }, async t => {
  await send(t, "/x/notes.openvaffel");
  await t.until("the name comes", () => t.$("shName").value === "Notes");
  t.click("shInstall");
  await t.until("sign-in shows in the sheet", () => t.$("shSign").contains(t.$("signin")) && t.vis("signin"));
  t.eq("saying why", t.text("siTitle"), "Sign in to save Notes");
  t.eq("and that it's free", t.text("siSub"), "It's free.");
  t.ok("not the separate sign-in card", !t.vis("signVeil"));
  t.ok("the sheet stays", t.vis("shareVeil"));
  await t.wait(() => t.vis("siMail"));
  t.type("siEmail", "ada@example.com");
  t.click("siSend");
  await t.wait(() => t.vis("siCodeRow"));
  t.type("siCode", "123456");
  await t.wait(() => t.vis("siProf"));
  t.click("siLater");
  await t.until("then Save again, by itself", () => t.count("share_install") === 2);
  await t.until("saved, the sheet closes", () => !t.vis("shareVeil"));
  t.ok("the sign-in left the sheet", !t.$("shSign").contains(t.$("signin")));
});

PC.test("shared", "Cancel while signing in puts the sign-in away and goes on", W => { W.shared["/x/a.openvaffel"] = peek("Alpha"); W.shared["/x/b.openvaffel"] = peek("Beta"); }, async t => {
  await send(t, "/x/a.openvaffel", "/x/b.openvaffel");
  await t.until("the first file", () => t.$("shName").value === "Alpha");
  t.click("shInstall");
  await t.until("sign-in shows in the sheet", () => t.$("shSign").contains(t.$("signin")));
  t.click("shCancel");
  await t.until("the next file", () => t.$("shName").value === "Beta");
  t.ok("the sign-in left the sheet", !t.$("shSign").contains(t.$("signin")));
  t.eq("nothing was saved", PCSTUB.W.answered.filter(a => a.op === "share_install" && a.done.ok && !a.done.ok.needs_sign_in).length, 0);
});
