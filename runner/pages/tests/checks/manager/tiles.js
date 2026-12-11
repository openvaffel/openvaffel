// Home's app tiles: buttons that open their app, and a menu (Open, Share…,
// Publish to Gallery…, Show in Finder; Rename…, Change Icon…; Delete…) from a right-click, the
// "···" button or Shift+F10.
const APPS = [
  { id: "tea-timer", name: "Tea Timer", model: "openvaffel", created: 300, installed: "/Applications/Tea Timer.app", icon: null },
  { id: "notes", name: "Notes", model: "openvaffel", created: 200, installed: "/Applications/Notes.app", icon: null },
];
const DRAFT = { id: "d7", request: "A clock", name: "Clock", phase: "building", started: 0, part: 1, parts: 3 };
const withApps = W => { W.apps = JSON.parse(JSON.stringify(APPS)); };
const tile = id => document.querySelector(`#list .app[data-app="${id}"]`);
const menu = () => document.getElementById("tileMenu");
const items = () => [...menu().querySelectorAll("[role=menuitem]")];
const item = text => items().find(i => i.textContent === text);
const ITEMS = "Open | Share… | Publish to Gallery… | Show in Finder | Rename… | Change Icon… | Delete…";
const open = () => !menu().hidden;
const tiles = async t => { await t.until("the tiles are drawn", () => !!tile("tea-timer")); };
const rect = e => e.getBoundingClientRect();
// Room above and below the page, then scrolled so the tile's top (or bottom) is at `y`.
async function place(t, d, edge, y) {
  document.body.style.padding = "1000px 0 1500px";
  scrollTo(0, scrollY + rect(d)[edge] - y);
  await t.settle();
}
const overlaps = (a, b) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;

PC.test("tiles", "a tile is a button that opens its app", W => { withApps(W); W.drafts = [DRAFT]; }, async t => {
  await tiles(t);
  const d = tile("tea-timer");
  t.eq("a button", d.getAttribute("role"), "button");
  t.eq("reached with Tab", d.tabIndex, 0);
  t.eq("named by its app", d.getAttribute("aria-label"), "Tea Timer");
  t.eq("it has a menu", d.getAttribute("aria-haspopup"), "menu");
  t.ok("with a ··· button kept out of Tab", !!d.querySelector(".tmore") && d.querySelector(".tmore").tabIndex === -1);
  let e = t.key(d, "Enter");
  t.ok("Enter is the tile's", e.defaultPrevented);
  await t.until("Enter opens the app", () => t.sent("open").length === 1);
  t.eq("that app", t.sent("open")[0].app, "tea-timer");
  t.key(tile("notes"), " ");
  await t.until("Space opens too", () => t.sent("open").some(r => r.app === "notes"));
  t.click(tile("notes"));
  await t.until("and a click", () => t.sent("open").length === 3);
  t.ok("no menu from opening", !open());
  const draft = document.querySelector("#list .app:not([data-app])");
  t.ok("a draft is a button too", draft && draft.getAttribute("role") === "button" && draft.tabIndex === 0);
  t.key(draft, "Enter");
  await t.until("Enter shows the draft", () => PCSTUB.calls("draft_show").some(a => a.id === "d7"));
});

PC.test("tiles", "drafts get no menu", W => { withApps(W); W.drafts = [DRAFT]; }, async t => {
  await tiles(t);
  const draft = document.querySelector("#list .app:not([data-app])");
  t.ok("no ··· on a draft", !draft.querySelector(".tmore"));
  t.ok("no menu promised", !draft.hasAttribute("aria-haspopup"));
  t.key(draft, "F10", { shift: true });
  t.key(draft, "ContextMenu");
  draft.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2, clientX: 100, clientY: 100 }));
  await t.settle();
  t.ok("Shift+F10, the menu key and a right-click open nothing", !open());
  t.ok("so no Rename…, Change Icon… or Delete…", !t.vis("nameVeil") && !t.vis("appDelVeil"));
});

PC.test("tiles", "··· opens the menu under the tile, focus on its first item", withApps, async t => {
  await tiles(t);
  const d = tile("tea-timer");
  await place(t, d, "top", 100);
  t.click(d.querySelector(".tmore"));
  t.ok("the menu opens", open() && t.vis("tileMenu"));
  t.eq("its items", items().map(i => i.textContent).join(" | "), ITEMS);
  t.eq("in three groups", [...menu().children].map(c => c.getAttribute("role") === "separator" ? "-" : "i").join(""), "iiii-ii-i");
  t.ok("the lines between them can't be focused", [...menu().querySelectorAll("[role=separator]")].every(s => s.tabIndex < 0 && s.tagName !== "BUTTON"));
  t.ok("Delete… is red", item("Delete…").classList.contains("danger") && getComputedStyle(item("Delete…")).color !== getComputedStyle(items()[0]).color);
  t.ok("as menu items", items().every(i => i.getAttribute("role") === "menuitem"));
  t.eq("named for the app", menu().getAttribute("aria-label"), "Tea Timer");
  t.eq("focus on Open", document.activeElement, items()[0]);
  t.ok("the tile shows it's open", d.classList.contains("open") && d.getAttribute("aria-expanded") === "true");
  t.ok("under the tile", rect(menu()).top >= rect(d).bottom - 1, JSON.stringify([rect(menu()).top, rect(d).bottom]));
  t.ok("never over it", !overlaps(rect(menu()), rect(d)));
  t.ok("inside the window", rect(menu()).left >= 8 && rect(menu()).right <= innerWidth - 8);
  t.eq("the ··· didn't open the app", t.count("open"), 0);
  t.click(d.querySelector(".tmore"));
  t.ok("··· again closes it", !open());
  t.ok("and the tile isn't marked open", !d.classList.contains("open") && !d.hasAttribute("aria-expanded"));
});

PC.test("tiles", "above the tile when there's no room below", withApps, async t => {
  await tiles(t);
  const d = tile("tea-timer");
  await place(t, d, "bottom", innerHeight - 12);
  t.ok("the tile sits at the bottom", innerHeight - rect(d).bottom < 30, rect(d).bottom);
  t.click(d.querySelector(".tmore"));
  t.ok("the menu opens", open());
  t.ok("above the tile", rect(menu()).bottom <= rect(d).top + 1, JSON.stringify([rect(menu()).bottom, rect(d).top]));
  t.ok("never over it", !overlaps(rect(menu()), rect(d)));
  t.ok("inside the window", rect(menu()).top >= 8);
  // A window off screen (as on CI) may send the scroll event late, so it's
  // sent here too, as scrolling does.
  scrollBy(0, -50);
  document.dispatchEvent(new Event("scroll"));
  await t.until("scrolling closes it", () => !open());
});

PC.test("tiles", "a right-click opens it at the pointer", withApps, async t => {
  await tiles(t);
  const d = tile("notes"), r = rect(d), x = r.left + 10, y = r.top + 10;
  const e = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2, clientX: x, clientY: y });
  d.dispatchEvent(e);
  t.ok("the system menu is kept away", e.defaultPrevented);
  t.ok("the menu opens", open());
  t.eq("for that app", menu().getAttribute("aria-label"), "Notes");
  const m = rect(menu());
  t.ok("at the pointer", Math.abs(m.left - x) < 1 && (Math.abs(m.top - y) < 1 || Math.abs(m.bottom - y) < 1), JSON.stringify([m.left, m.top, x, y]));
  document.body.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2, clientX: 5, clientY: 5 }));
  t.ok("a right-click elsewhere closes it", !open());
  d.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2, clientX: x, clientY: y }));
  document.body.click();
  t.ok("so does a click elsewhere", !open());
});

PC.test("tiles", "the keyboard: Shift+F10, arrows, Home, End, Escape, Tab", withApps, async t => {
  await tiles(t);
  const d = tile("tea-timer");
  d.focus();
  let e = t.key(d, "F10", { shift: true });
  t.ok("Shift+F10 opens it", open() && e.defaultPrevented);
  t.eq("on Open", document.activeElement, items()[0]);
  t.key(document.activeElement, "ArrowDown");
  t.eq("ArrowDown", document.activeElement, items()[1]);
  t.key(document.activeElement, "ArrowDown");
  t.eq("Publish to Gallery…", document.activeElement, item("Publish to Gallery…"));
  t.key(document.activeElement, "ArrowDown");
  t.key(document.activeElement, "ArrowDown");
  t.eq("ArrowDown steps over the line", document.activeElement, item("Rename…"));
  for (let k = 0; k < 3; k++) t.key(document.activeElement, "ArrowDown");
  t.eq("ArrowDown wraps", document.activeElement, items()[0]);
  t.key(document.activeElement, "ArrowUp");
  t.eq("ArrowUp wraps", document.activeElement, item("Delete…"));
  t.key(document.activeElement, "Home");
  t.eq("Home", document.activeElement, items()[0]);
  t.key(document.activeElement, "End");
  t.eq("End", document.activeElement, item("Delete…"));
  e = t.key(document.activeElement, "Escape");
  t.ok("Escape closes it", !open() && e.defaultPrevented);
  t.eq("focus back on the tile", document.activeElement, d);
  t.key(d, "ContextMenu");
  t.ok("the menu key opens it", open());
  t.key(document.activeElement, "Tab");
  t.ok("Tab closes it", !open());
  t.eq("focus back on the tile", document.activeElement, d);
  t.key(d, "ContextMenu");
  d.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 0 }));
  t.ok("the menu key's own contextmenu event doesn't close it", open());
  t.key(document.activeElement, "Enter");
  t.ok("Enter on Open closes it", !open());
  await t.until("and opens the app", () => t.sent("open").some(r => r.app === "tea-timer"));
  t.eq("focus back on the tile", document.activeElement, tile("tea-timer"));
});

PC.test("tiles", "Share… exports the app and opens the share sheet at the tile", withApps, async t => {
  await tiles(t);
  const d = tile("notes");
  t.click(d.querySelector(".tmore"));
  t.click(items()[1]);
  t.ok("the menu closes", !open());
  await t.until("asks the Helper for the file", () => t.count("share_export") === 1);
  t.eq("of that app", JSON.stringify(t.sent("share_export")[0]), JSON.stringify({ op: "share_export", app: "notes" }));
  await t.until("then the share sheet", () => PCSTUB.calls("share_sheet").length === 1);
  const a = PCSTUB.calls("share_sheet")[0], r = rect(tile("notes"));
  t.eq("with the file", a.file, "/sharing/1/Notes.vaffel");
  t.ok("at the tile", Math.abs(a.rect.x - r.left) < 1 && Math.abs(a.rect.y - r.top) < 1 && Math.abs(a.rect.w - r.width) < 1 && Math.abs(a.rect.h - r.height) < 1, JSON.stringify([a.rect, [r.left, r.top, r.width, r.height]]));
  t.eq("nothing said", t.text("appsMsg"), "");
});

PC.test("tiles", "Share that fails says why under the apps", withApps, async t => {
  PCSTUB.fail("share_export", "there's no room on this disk", { once: true });
  await tiles(t);
  t.click(tile("notes").querySelector(".tmore"));
  t.click(items()[1]);
  await t.until("says why", () => t.text("appsMsg") === "Couldn't share Notes. There's no room on this disk");
  t.ok("as a problem", t.$("appsMsg").classList.contains("bad"));
  t.eq("no sheet", PCSTUB.calls("share_sheet").length, 0);
  PCSTUB.sheetFails = "The share sheet couldn't open.";
  t.click(tile("notes").querySelector(".tmore"));
  t.click(items()[1]);
  await t.until("a sheet that can't open says so too", () => t.text("appsMsg") === "Couldn't share Notes. The share sheet couldn't open.");
});

PC.test("tiles", "Show in Finder reveals the app; a failure says why", withApps, async t => {
  await tiles(t);
  t.click(tile("tea-timer").querySelector(".tmore"));
  t.click(items()[3]);
  await t.until("asks to reveal it", () => t.count("reveal") === 1);
  t.eq("that app", t.sent("reveal")[0].app, "tea-timer");
  t.eq("nothing said", t.text("appsMsg"), "");
  PCSTUB.fail("reveal", "it isn't in Applications any more");
  t.click(tile("tea-timer").querySelector(".tmore"));
  t.click(items()[3]);
  await t.until("says why", () => t.text("appsMsg") === "Couldn't show Tea Timer in Finder. It isn't in Applications any more");
});

PC.test("tiles", "Open that fails says why under the apps", withApps, async t => {
  PCSTUB.fail("open", "not installed");
  await tiles(t);
  t.click(tile("tea-timer").querySelector(".tmore"));
  t.click(items()[0]);
  await t.until("says why", () => t.text("appsMsg") === "Couldn't open Tea Timer. Not installed");
  t.ok("as a problem", t.$("appsMsg").classList.contains("bad"));
});

PC.test("tiles", "on Windows: Show in File Explorer, and Share shows the file there", W => { window.PAGECHECK_WIN = true; withApps(W); W.win = true; }, async t => {
  await tiles(t);
  t.click(tile("notes").querySelector(".tmore"));
  t.eq("the items", items().map(i => i.textContent).join(" | "), ITEMS.replace("Finder", "File Explorer"));
  t.click(items()[1]);
  await t.until("Share exports it", () => t.count("share_export") === 1);
  await t.settle(100);
  t.eq("shown in File Explorer by the Helper: no sheet", PCSTUB.calls("share_sheet").length, 0);
  t.eq("and nothing said", t.text("appsMsg"), "");
  PCSTUB.fail("reveal", "it isn't there any more");
  t.click(tile("notes").querySelector(".tmore"));
  t.click(items()[3]);
  await t.until("a failure names File Explorer", () => t.text("appsMsg") === "Couldn't show Notes in File Explorer. It isn't there any more");
});

PC.test("tiles", "the shelf doesn't redraw under an open menu", W => { withApps(W); W.drafts = [Object.assign({}, DRAFT)]; }, async t => {
  await tiles(t);
  const d = tile("tea-timer");
  t.click(d.querySelector(".tmore"));
  t.W.drafts[0].part = 2;
  t.W.apps.push({ id: "new", name: "New one", created: 400, installed: "/Applications/New one.app", icon: null });
  const asked = PCSTUB.calls("drafts_list").length;
  await t.wait(() => PCSTUB.calls("drafts_list").length > asked + 1, 5000);
  await t.settle(100);
  t.ok("the refresh ran meanwhile", PCSTUB.calls("drafts_list").length > asked);
  t.ok("the menu stays open", open());
  t.ok("its tile is the same one", d.isConnected && d.classList.contains("open"));
  t.has("the draft's tile waits", t.text(document.querySelector("#list .app:not([data-app])")), "Step 1 of 3");
  // Escape in the menu (an offscreen window on CI may not keep focus there).
  const m = document.getElementById("tileMenu");
  t.key(m.contains(document.activeElement) ? document.activeElement : m.querySelector("[role=menuitem]"), "Escape");
  await t.until("closed, the shelf catches up", () => t.text(document.querySelector("#list .app:not([data-app])")).includes("Step 2 of 3"));
  t.eq("focus on the tile as drawn again", document.activeElement, tile("tea-timer"));
});

const nameSheet = () => !document.getElementById("nameVeil").hidden;
const delSheet = () => !document.getElementById("appDelVeil").hidden;
// Opens `text` in the tile's menu.
function choose(t, id, text) {
  t.click(tile(id).querySelector(".tmore"));
  t.click(item(text));
}

PC.test("tiles", "Rename… names the app in a sheet, and the tile says the name it got", withApps, async t => {
  await tiles(t);
  choose(t, "notes", "Rename…");
  t.ok("the menu closes", !open());
  await t.until("a sheet opens", nameSheet);
  t.eq("a dialog", t.$("nameVeil").firstElementChild.getAttribute("role"), "dialog");
  t.eq("named for the app", t.text("nmTitle"), "Rename Notes");
  t.eq("with its name in the field", t.$("nmName").value, "Notes");
  t.eq("ready to type over", document.activeElement, t.$("nmName"));
  t.eq("Cancel and Rename", [...t.$("nameVeil").querySelectorAll("button")].map(b => b.textContent).join(" | "), "Cancel | Rename");
  // The Helper keeps its own name for it (one that was taken gets a number).
  PCSTUB.on("rename", r => ({ ok: { id: r.app, name: "Pantry 2" } }), { once: true });
  t.type("nmName", "  Pantry ");
  t.key("nmName", "Enter");
  await t.until("Enter renames it", () => t.count("rename") === 1);
  t.eq("that app, the name trimmed", JSON.stringify(t.sent("rename")[0]), JSON.stringify({ op: "rename", app: "notes", name: "Pantry" }));
  await t.until("the sheet closes", () => !nameSheet());
  await t.until("the tile says the name it got", () => t.text(tile("notes").querySelector("span")) === "Pantry 2");
  t.eq("and is named so", tile("notes").getAttribute("aria-label"), "Pantry 2");
  t.eq("nothing said under the apps", t.text("appsMsg"), "");
});

PC.test("tiles", "Rename that fails says why in its sheet; Cancel and Escape leave the name", withApps, async t => {
  await tiles(t);
  choose(t, "tea-timer", "Rename…");
  await t.until("the sheet opens", nameSheet);
  t.type("nmName", "   ");
  t.click("nmGo");
  t.eq("a blank name is asked for", t.text("nmMsg"), "Type a name.");
  t.ok("as a problem", t.$("nmMsg").classList.contains("bad"));
  t.eq("without asking the Helper", t.count("rename"), 0);
  t.type("nmName", "Tea Timer");
  t.eq("typing clears it", t.text("nmMsg"), "");
  t.click("nmGo");
  await t.until("the same name just closes it", () => !nameSheet());
  t.eq("nothing asked", t.count("rename"), 0);
  PCSTUB.fail("rename", "An app called “Kettle” is already installed", { once: true });
  choose(t, "tea-timer", "Rename…");
  await t.until("the sheet opens again", nameSheet);
  t.type("nmName", "Kettle");
  PCSTUB.hold("rename", null, true);
  t.click("nmGo");
  await t.until("asked", () => PCSTUB.held("rename").length === 1);
  t.ok("Rename and the field wait meanwhile", t.$("nmGo").disabled && t.$("nmName").disabled);
  t.key(document.activeElement, "Escape");
  t.ok("Escape doesn't close it meanwhile", nameSheet());
  PCSTUB.release("rename");
  await t.until("says why in the sheet", () => t.text("nmMsg") === "An app called “Kettle” is already installed");
  t.ok("as a problem, the sheet open", t.$("nmMsg").classList.contains("bad") && nameSheet());
  t.ok("ready to try again", !t.$("nmGo").disabled && document.activeElement === t.$("nmName"));
  t.eq("the tile keeps its name", t.text(tile("tea-timer").querySelector("span")), "Tea Timer");
  t.key(document.activeElement, "Escape");
  await t.until("Escape closes it", () => !nameSheet());
  t.eq("focus back on the tile", document.activeElement, tile("tea-timer"));
  choose(t, "tea-timer", "Rename…");
  await t.until("and again", nameSheet);
  t.click("nmCancel");
  t.ok("Cancel closes it", !nameSheet());
  t.eq("one rename asked in all", t.count("rename"), 1);
});

PC.test("tiles", "Change Icon… picks a picture and the tile shows the new icon", withApps, async t => {
  await tiles(t);
  PCSTUB.picked = "/Users/ada/Pictures/kettle.png";
  choose(t, "tea-timer", "Change Icon…");
  await t.until("the open panel is asked for", () => PCSTUB.calls("pick_icon").length === 1);
  await t.until("then the Helper", () => t.count("set_icon") === 1);
  t.eq("with that app and picture", JSON.stringify(t.sent("set_icon")[0]), JSON.stringify({ op: "set_icon", app: "tea-timer", file: "/Users/ada/Pictures/kettle.png" }));
  await t.until("the tile shows it", () => tile("tea-timer").querySelector("img").getAttribute("src") === "data:image/png;base64,TkVXIElDT04=");
  t.eq("nothing said", t.text("appsMsg"), "");
  // Cancelled: nothing happens.
  PCSTUB.picked = null;
  choose(t, "notes", "Change Icon…");
  await t.until("the panel again", () => PCSTUB.calls("pick_icon").length === 2);
  await t.settle(100);
  t.eq("cancelled, nothing is asked", t.count("set_icon"), 1);
  t.eq("nor said", t.text("appsMsg"), "");
});

PC.test("tiles", "a picture that can't be an icon, or a panel that can't open, says why", withApps, async t => {
  await tiles(t);
  PCSTUB.picked = "/Users/ada/Pictures/huge.png";
  PCSTUB.fail("set_icon", "That picture is too big. Choose one under 10 MB.", { once: true });
  choose(t, "notes", "Change Icon…");
  await t.until("says why under the apps", () => t.text("appsMsg") === "Couldn't change the icon of Notes. That picture is too big. Choose one under 10 MB.");
  t.ok("as a problem", t.$("appsMsg").classList.contains("bad"));
  t.eq("the tile keeps its icon", tile("notes").querySelector("img").getAttribute("src"), "");
  PCSTUB.pickFails = "The panel couldn't open.";
  choose(t, "notes", "Change Icon…");
  await t.until("a panel that can't open says so", () => t.text("appsMsg") === "Couldn't change the icon of Notes. The panel couldn't open.");
  t.eq("and nothing goes to the Helper", t.count("set_icon"), 1);
});

const DELETE_SUB = bin => "It goes to the " + bin + ", with what it has saved. Its versions go too. You can't undo this from OpenVaffel.";

PC.test("tiles", "Delete… asks first; Cancel and Escape keep the app", withApps, async t => {
  await tiles(t);
  choose(t, "notes", "Delete…");
  await t.until("an alert opens", delSheet);
  const sheet = t.$("appDelVeil").firstElementChild;
  t.eq("an alertdialog", sheet.getAttribute("role"), "alertdialog");
  t.ok("modal, named and described", sheet.getAttribute("aria-modal") === "true" && sheet.getAttribute("aria-labelledby") === "dlTitle" && sheet.getAttribute("aria-describedby") === "dlSub");
  t.eq("asking about that app", t.text("dlTitle"), "Delete Notes?");
  t.eq("saying where it goes", t.text("dlSub"), DELETE_SUB("Trash"));
  t.eq("Cancel and Delete", [...sheet.querySelectorAll("button")].map(b => b.textContent).join(" | "), "Cancel | Delete");
  t.ok("Delete is the dangerous one", t.$("dlGo").classList.contains("danger"));
  t.eq("focus on Cancel", document.activeElement, t.$("dlCancel"));
  t.ok("no em dash in what it says", !/—/.test(t.text("dlTitle") + t.text("dlSub")));
  t.click("dlCancel");
  t.ok("Cancel closes it", !delSheet());
  choose(t, "notes", "Delete…");
  await t.until("again", delSheet);
  t.key(document.activeElement, "Escape");
  t.ok("Escape closes it", !delSheet());
  t.eq("focus back on the tile", document.activeElement, tile("notes"));
  choose(t, "notes", "Delete…");
  await t.until("and again", delSheet);
  t.click("appDelVeil");
  t.ok("so does a click beside it", !delSheet());
  await t.settle(100);
  t.eq("nothing deleted", t.count("delete"), 0);
  t.ok("the tile is there", !!tile("notes"));
});

PC.test("tiles", "Delete deletes the app; its tile goes and focus moves to the next", W => { withApps(W); W.apps.push({ id: "kettle", name: "Kettle", model: "openvaffel", created: 100, installed: "/Applications/Kettle.app", icon: null }); }, async t => {
  await tiles(t);
  choose(t, "notes", "Delete…");
  await t.until("asked first", delSheet);
  PCSTUB.hold("delete", null, true);
  t.click("dlGo");
  await t.until("deletes that app", () => PCSTUB.held("delete").length === 1);
  t.eq("by its id", JSON.stringify(t.sent("delete")[0]), JSON.stringify({ op: "delete", app: "notes" }));
  t.ok("Delete waits meanwhile", t.$("dlGo").disabled);
  t.click("dlCancel");
  t.key(document.activeElement, "Escape");
  t.ok("Cancel and Escape don't close it meanwhile", delSheet());
  PCSTUB.release("delete");
  await t.until("the sheet closes", () => !delSheet());
  await t.until("the tile goes", () => !tile("notes"));
  await t.until("focus on the app after it", () => document.activeElement === tile("kettle"));
  t.ok("the others stay", !!tile("tea-timer"));
  t.eq("nothing said", t.text("appsMsg"), "");
  // The last one: focus goes to the one before it.
  choose(t, "kettle", "Delete…");
  await t.until("asked", delSheet);
  t.click("dlGo");
  await t.until("gone", () => !tile("kettle"));
  await t.until("focus on the one before", () => document.activeElement === tile("tea-timer"));
});

PC.test("tiles", "Delete that fails says why in its alert and keeps the tile", withApps, async t => {
  await tiles(t);
  PCSTUB.fail("delete", "Couldn't close Notes. Quit it, then try again.", { once: true });
  choose(t, "notes", "Delete…");
  await t.until("asked", delSheet);
  t.click("dlGo");
  await t.until("says why in the alert", () => t.text("dlMsg") === "Couldn't close Notes. Quit it, then try again.");
  t.ok("as a problem, still open", t.$("dlMsg").classList.contains("bad") && delSheet());
  t.ok("the tile stays", !!tile("notes"));
  t.ok("ready to try again or cancel", !t.$("dlGo").disabled && document.activeElement === t.$("dlCancel"));
  t.click("dlGo");
  await t.until("tried again, it goes", () => !tile("notes"));
  t.eq("asked twice", t.count("delete"), 2);
});

PC.test("tiles", "on Windows Delete says Recycle Bin", W => { window.PAGECHECK_WIN = true; withApps(W); W.win = true; }, async t => {
  await tiles(t);
  choose(t, "notes", "Delete…");
  await t.until("asked", delSheet);
  t.eq("in Windows' words", t.text("dlSub"), DELETE_SUB("Recycle Bin"));
});

PC.test("tiles", "a tile with focus keeps it when the shelf is drawn again", withApps, async t => {
  await tiles(t);
  tile("tea-timer").focus();
  t.W.apps.push({ id: "new", name: "New one", created: 400, installed: "/Applications/New one.app", icon: null });
  await t.until("drawn again", () => !!tile("new"));
  t.eq("focus still on Tea Timer", document.activeElement, tile("tea-timer"));
});
