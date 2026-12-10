// Under Settings: the spending limit (own keys) and updates; the update line on home.
const withKey = W => { W.keys.add("anthropic"); W.provider = "anthropic"; W.build_model = "claude-sonnet-5-5"; };

PC.test("quiet", "the spending limit: shown with own keys, changed only above $0", withKey, async t => {
  t.click("pill");
  await t.until("the step happens", () => t.vis("setup"));
  t.eq("what it is", t.text("spNow"), "Your keys stop at $20 a month");
  t.click("spEdit");
  t.ok("Change opens the field", t.vis("limM") && !t.vis("spNow"));
  t.eq("with the limit", t.$("limM").value, "20");
  t.eq("Change becomes Cancel", t.text("spEdit"), "Cancel");
  t.$("limM").value = "0";
  t.click("limSave");
  t.eq("$0 isn't a limit", t.text("spHint"), "The limit needs to be more than $0.");
  t.eq("nothing sent", t.count("limits_set"), 0);
  t.$("limM").value = "35";
  t.key("limM", "Enter");
  await t.until("Enter saves it", () => t.count("limits_set") === 1);
  t.eq("as a number", t.sent("limits_set")[0].monthly, 35);
  await t.until("the line says the new limit", () => t.vis("spNow") && t.text("spNow") === "Your keys stop at $35 a month");
});

PC.test("quiet", "no spending limit without a key, nor on the first run", W => PCSTUB.firstRun(), async t => {
  await t.until("the step happens", () => t.vis("setup"));
  t.ok("no limit line", !t.vis("spSec"));
});

PC.test("quiet", "updates in Settings: on, off, check now", W => { W.update = { updates: true, auto: true, page: "https://openvaffel.com/download/" }; }, async t => {
  t.click("pill");
  await t.until("the step happens", () => t.vis("setup"));
  t.ok("the updates line", t.vis("updSec"));
  t.eq("checked daily", t.text("updNow"), "Updates: checked once a day");
  t.eq("Turn off", t.text("updToggle"), "Turn off");
  t.click("updToggle");
  await t.until("asks to turn them off", () => t.count("updates_set") === 1 && t.sent("updates_set")[0].auto === false);
  await t.until("says they're off", () => t.text("updNow") === "Updates: off" && t.text("updToggle") === "Turn on");
  t.click("updCheck");
  await t.until("Check now asks", () => t.count("update_check") === 1);
  await t.until("and says it's up to date", () => t.text("updNow") === "Updates: up to date");
});

PC.test("quiet", "an update that didn't install points to the download page", W => { W.update = { updates: true, auto: true, failed: "0.1.2", page: "https://openvaffel.com/download/" }; }, async t => {
  await t.until("the update line", () => t.vis("upd"));
  t.eq("what it says", t.text("updText"), "The update didn't install. Get the new version from openvaffel.com.");
  const a = t.$("updText").querySelector("a");
  t.ok("openvaffel.com is a link to the page", a && a.href === "https://openvaffel.com/download/");
  t.ok("no Restart", !t.vis("updGo"));
  t.click("updLater");
  t.ok("Later hides it", !t.vis("upd"));
});

PC.test("quiet", "Restart waits while an app is being made", W => { W.update = { updates: true, auto: true, ready: "0.1.2", page: "x" }; W.drafts = [{ id: "d1", request: "A clock", name: null, phase: "building", part: 1, parts: 2 }]; }, async t => {
  await t.until("Restart shows", () => t.vis("updGo"));
  t.click("updGo");
  t.eq("says why it waits", t.text("updText"), "An app is being made. Restart when it's done.");
  t.eq("nothing installed", t.count("update_install"), 0);
});
