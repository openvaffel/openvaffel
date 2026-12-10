// Publish to Gallery…: an app's tile menu opens a sheet for its listing; it
// needs an account with a name and @handle, and the app shows in the Gallery
// only once it's been checked.
const APPS = [
  { id: "tea-timer", name: "Tea Timer", model: "openvaffel", created: 300, installed: "/Applications/Tea Timer.app", icon: null },
  { id: "notes", name: "Notes", model: "openvaffel", created: 200, installed: "/Applications/Notes.app", icon: null },
];
const withApps = W => { W.apps = JSON.parse(JSON.stringify(APPS)); };
const named = W => { withApps(W); PCSTUB.signIn({ name: "Ada", handle: "ada" }); };
const tile = id => document.querySelector(`#list .app[data-app="${id}"]`);
const pubItem = () => document.querySelector('#tileMenu [data-item="pub"]');
const SENT = "Sent. It shows in the Gallery once it's been checked.";
async function openSheet(t, id = "tea-timer") {
  await t.wait(() => !!tile(id));
  t.click(tile(id).querySelector(".tmore"));
  await t.wait(() => !!pubItem());
  t.click(pubItem());
  await t.wait(() => t.vis("pubVeil"));
}
// Chooses `v` in the page's own menu `id` (Category or Licence).
function choose(t, id, v) {
  t.click(id);
  t.click(document.querySelector(`#${id}Box [data-v="${v}"]`));
}
function fill(t, o = {}) {
  t.type("pubTag", o.tagline ?? "Steeps tea for just long enough");
  t.type("pubDesc", o.description ?? "Pick a tea.\nIt rings when it's ready.");
  choose(t, "pubCat", o.category ?? "Life");
}
const options = id => [...document.querySelectorAll(`#${id}Box [role=menuitemradio]`)];

PC.test("publish", "the menu item comes after Share…, and the sheet has the listing's fields", named, async t => {
  await t.wait(() => !!tile("tea-timer"));
  t.click(tile("tea-timer").querySelector(".tmore"));
  const items = [...t.$("tileMenu").children].map(i => i.textContent);
  t.eq("after Share…", items.indexOf("Publish to Gallery…"), items.indexOf("Share…") + 1);
  t.click(pubItem());
  await t.until("the sheet opens", () => t.vis("pubVeil"));
  t.eq("marked modal", t.$("pubVeil").querySelector("[role=dialog]").getAttribute("aria-modal"), "true");
  t.eq("its title", t.text("pubTitle"), "Publish to the Gallery");
  t.eq("the name, filled in", t.$("pubName").value, "Tea Timer");
  t.eq("the tagline, empty", t.$("pubTag").value, "");
  t.ok("a description", t.vis("pubDesc"));
  t.ok("the page's own menus, no native pop-up", !t.$("pubVeil").querySelector("select") && t.$("pubCat").getAttribute("aria-haspopup") === "menu");
  const cats = options("pubCat").map(o => o.dataset.v);
  t.ok("categories to choose from", cats.length >= 5 && cats.includes("Life"), cats);
  t.eq("none chosen yet", t.text("pubCat"), "Choose…");
  t.ok("each fits the Gallery's 30 characters", cats.every(c => c.length >= 1 && c.length <= 30));
  const lics = options("pubLic").map(o => o.dataset.v);
  t.eq("MIT by default", t.text("pubLic"), "MIT");
  t.eq("and marked so", options("pubLic").filter(o => o.getAttribute("aria-checked") === "true").map(o => o.dataset.v).join(), "MIT");
  t.ok("each licence fits 40 characters", lics.length > 1 && lics.every(c => c.length >= 1 && c.length <= 40), lics);
  t.has("says the code is published", t.text("pubNote"), "Its code and icon are published, never what it saved, and others can remix it.");
  t.has("and when it shows", t.text("pubNote"), "It shows in the Gallery once it's been checked.");
  t.ok("Publish and Cancel", t.vis("pubGo") && t.vis("pubCancel") && t.text("pubGo") === "Publish" && t.text("pubCancel") === "Cancel");
  await t.until("focus goes to the tagline", () => document.activeElement === t.$("pubTag"));
  t.eq("nothing sent yet", t.count("publish"), 0);
});

PC.test("publish", "drafts get no Publish", W => { withApps(W); W.drafts = [{ id: "d7", request: "A clock", name: "Clock", phase: "done", started: 0, part: 1, parts: 3 }]; }, async t => {
  await t.wait(() => !!tile("tea-timer"));
  const draft = document.querySelector("#list .app:not([data-app])");
  t.ok("a draft has no menu", draft && !draft.querySelector(".tmore") && !draft.hasAttribute("aria-haspopup"));
});

PC.test("publish", "filled and sent: what goes, then Sent", named, async t => {
  await openSheet(t);
  t.click("pubGo");
  t.eq("a tagline is needed first", t.text("pubMsg"), "Write a tagline: one line about what it does.");
  t.eq("focus on it", document.activeElement, t.$("pubTag"));
  t.type("pubTag", "Steeps tea");
  t.click("pubGo");
  t.eq("and a category", t.text("pubMsg"), "Choose a category.");
  t.eq("nothing sent", t.count("publish"), 0);
  fill(t);
  choose(t, "pubLic", "Apache-2.0");
  t.eq("the menu shows the choice", t.text("pubLic"), "Apache-2.0");
  PCSTUB.hold("publish");
  t.click("pubGo");
  await t.wait(() => PCSTUB.held("publish").length === 1);
  t.eq("while it goes", t.text("pubGo"), "Publishing…");
  t.ok("held", t.$("pubGo").disabled && t.$("pubTag").disabled);
  t.eq("saying what happens", t.text("pubMsg"), "Taking a picture of it and sending it…");
  t.click("pubGo");
  await t.settle();
  t.eq("one sending only", t.count("publish"), 1);
  t.eq("what's sent", JSON.stringify(t.sent("publish")[0]), JSON.stringify({ op: "publish", app: "tea-timer", name: "Tea Timer", tagline: "Steeps tea for just long enough",
    description: "Pick a tea.\nIt rings when it's ready.", category: "Life", licence: "Apache-2.0" }));
  PCSTUB.release("publish");
  await t.until("Sent", () => t.text("pubMsg") === SENT);
  t.ok("not as a problem", !t.$("pubMsg").classList.contains("bad"));
  t.ok("no Publish again", !t.vis("pubGo"));
  t.eq("Done closes", t.text("pubCancel"), "Done");
  t.click("pubCancel");
  t.ok("closed", !t.vis("pubVeil"));
  t.click(tile("tea-timer").querySelector(".tmore"));
  t.eq("the menu says it's waiting", pubItem().textContent, "Waiting for review");
});

PC.test("publish", "signed out: sign in in the sheet, then it's sent by itself", withApps, async t => {
  await openSheet(t);
  fill(t);
  t.click("pubGo");
  await t.until("sign-in shows in the sheet", () => t.$("pubSign").contains(t.$("signin")) && t.vis("signin"));
  t.eq("saying why", t.text("siTitle"), "Sign in to publish Tea Timer");
  t.ok("not the separate sign-in card", !t.vis("signVeil"));
  t.ok("Publish works again", !t.$("pubGo").disabled);
  await t.wait(() => t.vis("siMail"));
  t.type("siEmail", "ada@example.com");
  t.click("siSend");
  await t.wait(() => t.vis("siCodeRow"));
  t.type("siCode", "123456");
  await t.until("then a name and @handle, in the sheet", () => t.vis("siProf") && t.$("pubSign").contains(t.$("signin")));
  t.type("siName", "Ada");
  t.type("siHandle", "ada");
  t.click("siSave");
  await t.until("then the same again, by itself", () => t.count("publish") === 2);
  await t.until("and sent", () => t.text("pubMsg") === SENT);
  t.ok("the sign-in left the sheet", !t.$("pubSign").contains(t.$("signin")));
  t.eq("with what was filled in", t.sent("publish")[1].tagline, "Steeps tea for just long enough");
});

PC.test("publish", "no name and @handle yet: says so, and Choose a name", W => { withApps(W); PCSTUB.signIn(); }, async t => {
  await openSheet(t);
  fill(t);
  t.click("pubGo");
  await t.until("says so", () => t.text("pubMsg") === "Publishing needs a name and @handle. They show on your app in the Gallery.");
  t.ok("offers Choose a name", t.vis("pubChoose") && t.text("pubChoose") === "Choose a name");
  await t.until("focus on it", () => document.activeElement === t.$("pubChoose"));
  t.click("pubChoose");
  await t.until("the profile step, in the sheet", () => t.vis("siProf") && t.$("pubSign").contains(t.$("signin")));
  t.ok("not the separate card", !t.vis("signVeil"));
  t.type("siName", "Ada");
  t.type("siHandle", "ada");
  t.click("siSave");
  await t.until("saved", () => t.sent("set_profile").length === 1);
  await t.until("then sent by itself", () => t.text("pubMsg") === SENT);
  t.eq("twice asked in all", t.count("publish"), 2);
});

PC.test("publish", "a refusal from the server is shown, and Publish works again", W => { named(W); PCSTUB.fail("publish", "That id belongs to another app. Choose another.", { once: true }); }, async t => {
  await openSheet(t);
  fill(t);
  t.click("pubGo");
  await t.until("the server's words", () => t.text("pubMsg") === "That id belongs to another app. Choose another.");
  t.ok("as a problem", t.$("pubMsg").classList.contains("bad"));
  t.ok("Publish works again", t.vis("pubGo") && !t.$("pubGo").disabled && !t.$("pubTag").disabled);
  t.click("pubGo");
  await t.until("and sends", () => t.text("pubMsg") === SENT);
});

PC.test("publish", "Escape closes it, focus comes back to the tile, and the sign-in goes", withApps, async t => {
  await openSheet(t);
  await t.wait(() => t.$("pubVeil").contains(document.activeElement));
  const inside = [...t.$("pubVeil").querySelectorAll('button:not(:disabled), input:not(:disabled), textarea, a[href], [tabindex="0"]')].filter(e => e.getClientRects().length);
  t.ok("the menus are reached with Tab", inside.includes(t.$("pubCat")) && inside.includes(t.$("pubLic")));
  inside.at(-1).focus();
  t.key(inside.at(-1), "Tab");
  t.eq("Tab stays inside", document.activeElement, inside[0]);
  t.click("pubCat");
  t.ok("the category menu opens", options("pubCat")[0].offsetParent !== null);
  t.key(document.activeElement, "Escape");
  t.ok("Escape closes the menu first", options("pubCat")[0].offsetParent === null && t.vis("pubVeil"));
  t.eq("focus back on it", document.activeElement, t.$("pubCat"));
  fill(t);
  t.click("pubGo");
  await t.wait(() => t.$("pubSign").contains(t.$("signin")));
  const e = t.key(document.activeElement, "Escape");
  t.ok("Escape closes it", !t.vis("pubVeil") && e.defaultPrevented);
  t.ok("the sign-in is put away", !t.$("pubSign").contains(t.$("signin")));
  await t.until("focus back on the tile", () => document.activeElement === tile("tea-timer"));
  t.eq("nothing sent", t.count("sign_in_start"), 0);
});

PC.test("publish", "the menu says where an app stands, asked only as a menu opens", W => { named(W); W.mine = { "tea-timer": { state: "published" }, notes: { state: "rejected", reason: "It opens blank" } }; }, async t => {
  await t.wait(() => !!tile("tea-timer"));
  t.eq("not asked at the start", t.count("my_apps"), 0);
  t.click(tile("tea-timer").querySelector(".tmore"));
  await t.until("asked as the menu opens", () => t.count("my_apps") === 1);
  await t.until("Published", () => pubItem().textContent === "Published");
  t.click(pubItem());
  await t.wait(() => t.vis("pubVeil"));
  t.eq("the sheet says what sending again does", t.text("pubState"), "It's in the Gallery. Sending it again sends a new version for review.");
  t.click("pubCancel");
  t.click(tile("notes").querySelector(".tmore"));
  t.eq("a rejected one can be sent again", pubItem().textContent, "Publish to Gallery…");
  t.click(pubItem());
  await t.wait(() => t.vis("pubVeil"));
  t.eq("with why it wasn't accepted", t.text("pubState"), "The last one sent wasn't accepted: It opens blank. You can change it and send it again.");
  t.eq("asked once a minute at most", t.count("my_apps"), 1);
});

PC.test("publish", "closed while sending: the answer shows under the apps", named, async t => {
  await openSheet(t);
  fill(t);
  PCSTUB.hold("publish");
  t.click("pubGo");
  await t.wait(() => PCSTUB.held("publish").length === 1);
  t.click("pubCancel");
  t.ok("closed", !t.vis("pubVeil"));
  PCSTUB.release("publish");
  await t.until("said under the apps", () => t.text("appsMsg") === "Tea Timer was sent. It shows in the Gallery once it's been checked.");
});

