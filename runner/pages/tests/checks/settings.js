// Settings and the first run: three cards, each opening its dropdown under it.
const CARDS = () => [...document.querySelectorAll("#opts > .opt")];
const card = v => document.querySelector(`#opts > .opt[data-v="${v}"]`);
const DROP = { ov: "detOv", key: "detKey", local: "detLocal" };
// Only `v`'s card is chosen and open, with its dropdown right under it.
function onlyOpen(t, v, when) {
  for (const c of CARDS()) {
    const me = c.dataset.v === v;
    t.eq(when + ": " + c.dataset.v + " card " + (me ? "chosen" : "not chosen"), c.getAttribute("aria-checked"), String(me));
    t.eq(when + ": " + c.dataset.v + " card " + (me ? "open" : "closed"), c.classList.contains("open"), me);
    t.eq(when + ": " + c.dataset.v + " dropdown " + (me ? "shown" : "hidden"), t.vis(DROP[c.dataset.v]), me);
    t.eq(when + ": only the chosen card takes Tab (" + c.dataset.v + ")", c.tabIndex, me ? 0 : -1);
  }
}

PC.test("settings", "first run is the welcome with three cards", W => PCSTUB.firstRun(), async t => {
  await t.until("the welcome shows", () => t.vis("setup"));
  t.ok("home is not shown over it", !t.vis("home"));
  t.eq("its title", t.text("setTitle"), "Welcome to OpenVaffel");
  t.eq("the question", t.text("setLead"), "Which AI should build your apps?");
  t.eq("three cards", CARDS().length, 3);
  t.eq("the cards' names", CARDS().map(c => c.querySelector("b").textContent).join(" | "), "Our AI | Your own AI key | AI on this computer");
  t.eq("a radio group", t.$("opts").getAttribute("role"), "radiogroup");
  t.ok("each card's dropdown follows it", CARDS().every(c => c.nextElementSibling && c.nextElementSibling.id === DROP[c.dataset.v]));
  onlyOpen(t, "ov", "at first");
  t.eq("signed out, the button says Continue", t.text("setGo"), "Continue");
  t.ok("Back is there", t.vis("pBack"));
  t.ok("Download Ollama isn't shown on Our AI", !t.vis("setGet"));
});

PC.test("settings", "choosing a card opens its dropdown and closes the others", W => PCSTUB.firstRun(), async t => {
  await t.wait(() => t.vis("setup"));
  t.click(card("key"));
  onlyOpen(t, "key", "after choosing the key card");
  t.eq("the key card's button", t.text("setGo"), "Add key");
  t.click(card("local"));
  onlyOpen(t, "local", "after choosing AI on this computer");
  t.click(card("ov"));
  onlyOpen(t, "ov", "back on Our AI");
  t.eq("nothing switched by choosing", t.count("connect") + t.count("settings_set"), 0);
});

PC.test("settings", "keyboard moves between the cards", W => PCSTUB.firstRun(), async t => {
  await t.wait(() => t.vis("setup"));
  card("ov").focus();
  let e = t.key(card("ov"), "ArrowDown");
  t.ok("ArrowDown is the page's", e.defaultPrevented);
  onlyOpen(t, "key", "ArrowDown from Our AI");
  t.eq("focus follows ArrowDown", document.activeElement, card("key"));
  t.key(card("key"), "ArrowRight");
  onlyOpen(t, "local", "ArrowRight from the key card");
  t.key(card("local"), "ArrowDown");
  onlyOpen(t, "ov", "ArrowDown from the last card wraps");
  t.eq("focus wraps too", document.activeElement, card("ov"));
  t.key(card("ov"), "ArrowUp");
  onlyOpen(t, "local", "ArrowUp from the first card wraps");
  t.key(card("local"), "ArrowLeft");
  onlyOpen(t, "key", "ArrowLeft");
  e = t.key(card("ov"), "Enter");
  t.ok("Enter is the page's", e.defaultPrevented);
  onlyOpen(t, "ov", "Enter on a card");
  t.key(card("local"), " ");
  onlyOpen(t, "local", "Space on a card");
});

PC.test("settings", "opened from the chip, the card in use is chosen", W => { W.keys.add("anthropic"); W.provider = "anthropic"; W.build_model = "claude-sonnet-5-5"; }, async t => {
  t.ok("home first", t.vis("home") && !t.vis("setup"));
  t.eq("the chip", t.text("pillText"), "Your Anthropic key · Claude Sonnet 5.5");
  t.click("pill");
  await t.until("settings show", () => t.vis("setup") && !t.vis("home"));
  t.eq("its title", t.text("setTitle"), "Settings");
  onlyOpen(t, "key", "opened");
  t.eq("a saved key chosen: Done", t.text("setGo"), "Done");
  t.click("pBack");
  t.ok("Back goes home", t.vis("home") && !t.vis("setup") && !t.vis("pBack"));
  t.eq("Back switched nothing", t.count("connect") + t.count("settings_set"), 0);
});

PC.test("settings", "Back is held while a switch is in flight", W => { PCSTUB.signIn(); W.keys.add("anthropic"); W.provider = "anthropic"; W.build_model = "claude-sonnet-5-5"; }, async t => {
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click(card("ov"));
  await t.until("signed in, Our AI says Done", () => t.text("setGo") === "Done");
  PCSTUB.hold("connect");
  t.click("setGo");
  await t.until("the switch is asked for", () => PCSTUB.held("connect").length === 1);
  t.ok("the button is held while it runs", t.$("setGo").disabled);
  t.eq("what it tries", JSON.stringify(PCSTUB.held("connect")[0]), JSON.stringify({ op: "connect", provider: "openvaffel", model: "openvaffel", key: "" }));
  t.click("pBack");
  t.ok("Back does nothing meanwhile", t.vis("setup") && !t.vis("home"));
  t.click(card("key"));
  t.ok("nor does choosing another card", card("ov").getAttribute("aria-checked") === "true");
  t.click("setGo");
  await t.settle(100);
  t.eq("nor a second press", t.count("connect"), 1);
  PCSTUB.release("connect");
  await t.until("once it works, home", () => t.vis("home") && !t.vis("setup"));
  t.eq("Our AI builds now", t.W.provider, "openvaffel");
  t.has("the chip says so", t.text("pillText"), "Our AI");
});

PC.test("settings", "a switch that fails stays on the page and says why", W => { PCSTUB.signIn(); W.keys.add("anthropic"); W.provider = "anthropic"; W.build_model = "claude-sonnet-5-5"; }, async t => {
  PCSTUB.on("connect", { ok: { connected: false, message: "OpenVaffel doesn't offer that model." } });
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click(card("ov"));
  await t.wait(() => t.text("setGo") === "Done");
  t.click("setGo");
  await t.until("it says why", () => t.text("cs") === "OpenVaffel doesn't offer that model.");
  t.ok("as a problem", t.$("cs").classList.contains("bad"));
  t.ok("still on settings", t.vis("setup") && !t.vis("home"));
  t.ok("the button works again", !t.$("setGo").disabled);
  t.eq("still the key", t.W.provider, "anthropic");
});
