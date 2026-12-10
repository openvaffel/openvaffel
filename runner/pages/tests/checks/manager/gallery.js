// The Gallery: apps others made. Getting one needs an account.
const listing = (id, o = {}) => Object.assign({ id, name: "App " + id, maker: "Kari", tagline: "Does " + id, version: 1, sha256: "h-" + id, powers: [], installed: false, app: null }, o);
const six = W => { W.gallery = ["a", "b", "c", "d", "e", "f"].map(id => listing(id)); };
const openGallery = async t => { t.click("toExplore"); await t.wait(() => t.vis("explore") && document.querySelectorAll("#pgrid .card").length > 0); };
const cardOf = name => [...document.querySelectorAll("#pgrid .card")].find(c => c.textContent.includes(name));

PC.test("gallery", "the Gallery lists apps: five featured, the rest as cards", six, async t => {
  t.eq("the way in says Gallery", t.text("toExplore"), "Gallery");
  t.eq("and what it is", t.$("toExplore").title, "Apps others made");
  await openGallery(t);
  t.ok("home is gone, Back is there", !t.vis("home") && t.vis("pBack"));
  t.eq("five featured", document.querySelectorAll("#track .slide").length, 5);
  t.eq("the rest are cards", document.querySelectorAll("#pgrid .card").length, 1);
  t.eq("a card names its app", t.text(cardOf("App f").querySelector("b")), "App f");
  t.eq("and its maker", t.text(cardOf("App f").querySelector(".by span:last-child")), "Kari");
  t.ok("the first featured is marked", t.text(document.querySelector('#hNames [aria-current="true"]')).includes("App a"));
  t.ok("Previous is off at the start", t.$("hPrev").disabled && !t.$("hNext").disabled);
  t.click("pBack");
  t.ok("Back goes home", t.vis("home") && !t.vis("explore"));
});

PC.test("gallery", "getting an app needs sign-in, then it goes on by itself", six, async t => {
  await openGallery(t);
  t.key(cardOf("App f"), "Enter");
  t.ok("Enter opens a card's sheet", t.vis("exploreVeil"));
  t.eq("its name", t.text("pdName"), "App f");
  t.eq("who made it", t.text("pdBy"), "Kari");
  t.eq("Make your own", t.text("pdGet"), "Make your own");
  t.click("pdGet");
  await t.until("asks to get it, with what the sheet showed", () => t.count("explore_install") === 1);
  t.eq("what's sent", JSON.stringify(t.sent("explore_install")[0]), JSON.stringify({ op: "explore_install", id: "f", shown: { version: 1, sha256: "h-f", powers: [] }, prompt: "" }));
  await t.until("sign-in shows in the sheet", () => t.$("pdSign").contains(t.$("signin")) && t.vis("signin"));
  t.eq("saying why", t.text("siTitle"), "Sign in to get App f");
  t.eq("and that it's free", t.text("siSub"), "It's free.");
  t.ok("not the separate sign-in card", !t.vis("signVeil"));
  t.ok("Make your own works again", !t.$("pdGet").disabled);
  await t.wait(() => t.vis("siMail"));
  t.type("siEmail", "ada@example.com");
  t.click("siSend");
  await t.wait(() => t.vis("siCodeRow"));
  t.type("siCode", "123456");
  await t.wait(() => t.vis("siProf"));
  t.click("siLater");
  await t.until("then the same get again, by itself", () => t.count("explore_install") === 2);
  await t.until("it's got and opening", () => t.text("pdMsg") === "App f is in your Applications. It's opening now.");
  t.ok("the sign-in left the sheet", !t.$("pdSign").contains(t.$("signin")));
  t.eq("now it's here: Open", t.text("pdGet"), "Open");
  t.click("pdGet");
  await t.until("Open opens the copy here", () => t.sent("open").some(r => r.app === "app-f"));
});

PC.test("gallery", "an app that changed since the sheet showed it", W => { six(W); PCSTUB.signIn(); W.galleryNow.f = listing("f", { name: "App f 2", version: 2, sha256: "h-f2", powers: ["internet"] }); }, async t => {
  await openGallery(t);
  t.click(cardOf("App f"));
  t.click("pdGet");
  await t.until("says it changed", () => t.text("pdMsg") === "This app changed since you opened it. Look it over, then try again.");
  t.ok("as a problem", t.$("pdMsg").classList.contains("bad"));
  t.eq("the sheet shows it as it is now", t.text("pdName"), "App f 2");
  t.ok("the card too", !!cardOf("App f 2"));
  t.eq("nothing got yet", t.count("open"), 0);
  t.click("pdGet");
  await t.until("Get again sends the new listing", () => t.count("explore_install") === 2);
  t.eq("with what's shown now", JSON.stringify(t.sent("explore_install")[1].shown), JSON.stringify({ version: 2, sha256: "h-f2", powers: ["internet"] }));
  await t.until("and gets it", () => t.text("pdMsg") === "App f 2 is in your Applications. It's opening now.");
});

PC.test("gallery", "while getting: Getting…, and no second get", W => { six(W); PCSTUB.signIn(); }, async t => {
  await openGallery(t);
  t.click(cardOf("App f"));
  PCSTUB.hold("explore_install");
  t.click("pdGet");
  await t.wait(() => PCSTUB.held("explore_install").length === 1);
  t.eq("the button says so", t.text("pdGet"), "Getting…");
  t.ok("and is held", t.$("pdGet").disabled);
  t.eq("what's going on", t.text("pdMsg"), "Downloading it and checking it…");
  t.click("pdGet");
  t.click("pdPlain");
  await t.settle(100);
  t.eq("one get only", t.count("explore_install"), 1);
  PCSTUB.release("explore_install");
  await t.until("then done", () => t.text("pdGet") === "Open");
});

PC.test("gallery", "the Gallery can't be reached: Try again", W => { six(W); PCSTUB.fail("explore_list", "couldn't reach the Gallery", { once: true }); }, async t => {
  t.click("toExplore");
  await t.until("says so plainly", () => t.text("pMsg").startsWith("The Gallery can't be reached right now."));
  const again = t.$("pMsg").querySelector(".link");
  t.ok("with Try again", again && again.textContent === "Try again");
  t.click(again);
  await t.until("Try again lists the apps", () => document.querySelectorAll("#pgrid .card").length === 1);
});

PC.test("gallery", "an empty Gallery says so", null, async t => {
  t.click("toExplore");
  await t.until("says so", () => t.text("pMsg") === "Nothing in the Gallery yet.");
});

PC.test("gallery", "a Make your own link opens the app's sheet, holding its words", W => six(W), async t => {
  t.W.inbox.push("openvaffel://gallery/c?prompt=hi");
  await window.__shared();
  await t.until("the link is asked about", () => t.count("explore_link") === 1);
  await t.until("the sheet shows the app", () => t.vis("exploreVeil") && t.text("pdName") === "App c");
  t.eq("nothing installed by a link", t.count("explore_install"), 0);
  t.W.inbox.push("openvaffel://gallery/c?prompt=hi");
  await window.__shared();
  await t.settle(100);
  t.eq("the same link again is let go", t.count("explore_link"), 1);
});

PC.test("gallery", "a card's sheet: focus goes in, Tab stays inside, Escape closes it and focus comes back", six, async t => {
  await openGallery(t);
  const card = cardOf("App f");
  card.focus();
  t.key(card, "Enter");
  t.ok("open", t.vis("exploreVeil"));
  t.eq("marked modal", document.querySelector("#exploreVeil [role=dialog]").getAttribute("aria-modal"), "true");
  await t.until("focus moves into the sheet", () => t.$("exploreVeil").contains(document.activeElement));
  const inside = [...t.$("exploreVeil").querySelectorAll('button:not(:disabled), input:not(:disabled), textarea, a[href], [tabindex="0"]')].filter(e => e.getClientRects().length);
  inside.at(-1).focus();
  t.key(inside.at(-1), "Tab");
  t.ok("Tab from the last goes to the first", document.activeElement === inside[0]);
  t.key(inside[0], "Tab", { shift: true });
  t.ok("Shift-Tab from the first goes to the last", document.activeElement === inside.at(-1));
  t.key(document.activeElement, "Escape");
  t.ok("Escape closes it", !t.vis("exploreVeil"));
  await t.until("focus back on the card", () => document.activeElement === card);
});
