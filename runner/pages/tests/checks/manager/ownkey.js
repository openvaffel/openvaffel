// Your own AI key: pasting one, saved keys as cards, Remove.
const keyCard = () => document.querySelector('#opts > .opt[data-v="key"]');
const lines = () => [...document.querySelectorAll("#cards > .kl")];
const line = id => document.querySelector(`#cards > .kl[data-key="${id}"]`);
const chips = () => [...document.querySelectorAll("#okModel .chip")].map(c => c.textContent + (c.classList.contains("on") ? "*" : ""));
const twoKeys = W => { W.keys.add("anthropic"); W.keys.add("openrouter"); W.provider = "anthropic"; W.build_model = "claude-opus-5-5"; };

PC.test("ownkey", "a pasted key names its service", W => PCSTUB.firstRun(), async t => {
  await t.wait(() => t.vis("setup"));
  t.click(keyCard());
  t.ok("the key field", t.vis("okKey"));
  t.ok("no service line before a key", !t.vis("okWho"));
  t.eq("no saved keys: Add a key", t.text("kAdd"), "Add a key");
  t.ok("no Your keys heading", !t.vis("kCap"));
  t.type("okKey", "sk-abc123");
  t.has("sk- alone asks which service", t.text("okWho"), "Keys starting with sk- come from many services. Which one is this?");
  t.ok("with a menu of services", !!t.$("okProvSel"));
  t.type("okKey", "sk-ant-api03-abc");
  t.has("sk-ant- is Anthropic", t.text("okWho"), "Anthropic key");
  t.eq("Anthropic's models, the first picked", chips().join(", "), "Sonnet 5.5*, Opus 5.5, Haiku 5.5");
  t.eq("where to get one", t.$("okWhere").href, "https://console.anthropic.com/settings/keys");
  t.eq("the button", t.text("setGo"), "Add key");
  t.type("okKey", "sk-or-v1-abc");
  t.has("sk-or- is OpenRouter", t.text("okWho"), "OpenRouter key");
  t.eq("OpenRouter's models", chips().join(", "), "DeepSeek V4.1 Flash*, GLM 5.3");
  t.has("with its note", t.text("okModel"), "Experimental: careful, but may not finish.");
  t.eq("OpenRouter's key page", t.$("okWhere").href, "https://openrouter.ai/keys");
  t.click(document.querySelectorAll("#okModel .chip")[1]);
  t.eq("a model chip picks", chips().join(", "), "DeepSeek V4.1 Flash, GLM 5.3*");
  t.click("okChangeProv");
  t.has("Change asks for the service", t.text("okWho"), "Which service is this key from?");
  t.eq("nothing tried yet", t.count("connect"), 0);
});

PC.test("ownkey", "a working key is added, and builds from then on", W => PCSTUB.firstRun(), async t => {
  await t.wait(() => t.vis("setup"));
  t.click(keyCard());
  t.type("okKey", "sk-ant-good");
  const e = t.key("okKey", "Enter");
  t.ok("Enter in the field adds it", e.defaultPrevented);
  await t.until("it's tried with the key and the model picked", () => t.count("connect") === 1);
  t.eq("what's sent", JSON.stringify(t.sent("connect")[0]), JSON.stringify({ op: "connect", provider: "anthropic", model: "claude-sonnet-5-5", key: "sk-ant-good" }));
  await t.until("then home", () => t.vis("home") && !t.vis("setup"));
  t.eq("what home says", t.text("s"), "Your Anthropic key works. You pay Anthropic for builds.");
  t.eq("the chip", t.text("pillText"), "Your Anthropic key · Claude Sonnet 5.5");
  t.ok("with the key mark", t.vis("pillKey"));
  t.eq("the field is cleared", t.$("okKey").value, "");
});

PC.test("ownkey", "a refused key says so and stays", W => { PCSTUB.firstRun(); W.badKeys.add("sk-ant-bad"); }, async t => {
  await t.wait(() => t.vis("setup"));
  t.click(keyCard());
  t.click("setGo");
  t.eq("no key yet", t.text("okMsg"), "Paste your key first.");
  t.eq("nothing tried", t.count("connect"), 0);
  await t.settle();
  t.type("okKey", "sk-ant-bad");
  t.click("setGo");
  await t.until("the service's answer, then what to do", () => t.text("okMsg") === "Anthropic didn't accept that key. Check that it's all there, or make a new one.");
  t.ok("as a problem", t.$("okMsg").classList.contains("bad"));
  t.ok("still on the page", t.vis("setup") && !t.vis("home"));
  t.eq("the key stays in the field", t.$("okKey").value, "sk-ant-bad");
  t.ok("the button works again", !t.$("setGo").disabled && t.text("setGo") === "Add key");
  t.eq("nothing switched", t.W.configured, false);
});

PC.test("ownkey", "a refusal that isn't the key's is said as it is", W => PCSTUB.firstRun(), async t => {
  PCSTUB.on("connect", { ok: { connected: false, message: "Anthropic has no model called claude-sonnet-5-5." } });
  await t.wait(() => t.vis("setup"));
  t.click(keyCard());
  t.type("okKey", "sk-ant-x");
  t.click("setGo");
  await t.until("the reason alone", () => t.text("okMsg") === "Anthropic has no model called claude-sonnet-5-5.");
});

PC.test("ownkey", "saved keys are cards, the one in use marked", twoKeys, async t => {
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.ok("the key card is open", t.vis("detKey"));
  t.eq("a card per key, in order", lines().map(l => l.dataset.key).join(","), "anthropic,openrouter");
  t.ok("Your keys heading", t.vis("kCap") && t.text("kCap") === "Your keys");
  t.eq("Add another key", t.text("kAdd"), "Add another key");
  t.eq("the one in use is chosen", line("anthropic").getAttribute("aria-checked"), "true");
  t.has("and says In use", t.text(line("anthropic")), "In use");
  t.ok("the other doesn't", !t.text(line("openrouter")).includes("In use"));
  t.eq("its model menu shows its model", t.text(line("anthropic").querySelector(".mbtn")), "Opus 5.5");
  t.eq("a key not in use shows the suggested model", t.text(line("openrouter").querySelector(".mbtn")), "DeepSeek V4.1 Flash");
  t.ok("each has Remove", lines().every(l => l.querySelector(".act") && l.querySelector(".act").textContent === "Remove"));
  t.eq("the button", t.text("setGo"), "Done");
  t.eq("the spending limit shows", t.text("spNow"), "Your keys stop at $20 a month");
  t.click(line("openrouter"));
  t.eq("choosing another card", line("openrouter").getAttribute("aria-checked"), "true");
  t.eq("only one chosen", lines().filter(l => l.getAttribute("aria-checked") === "true").length, 1);
  t.click("setGo");
  await t.until("Done tries it with the saved key", () => t.count("connect") === 1);
  t.eq("what's sent", JSON.stringify(t.sent("connect")[0]), JSON.stringify({ op: "connect", provider: "openrouter", model: "deepseek/deepseek-v4.1-flash", key: "" }));
  await t.until("then home", () => t.vis("home"));
  t.eq("OpenRouter builds now, the model by its name", t.text("pillText"), "Your OpenRouter key · DeepSeek V4.1 Flash");
});

PC.test("ownkey", "another model for the key in use is saved as it is", twoKeys, async t => {
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click(line("anthropic").querySelector(".mbtn"));
  const pop = line("anthropic").querySelector(".pop");
  t.ok("the model menu opens", !pop.hidden);
  t.eq("its button says so", line("anthropic").querySelector(".mbtn").getAttribute("aria-expanded"), "true");
  t.click([...pop.querySelectorAll("[role=menuitemradio]")].find(b => b.textContent === "Sonnet 5.5"));
  t.ok("picking closes it", line("anthropic").querySelector(".pop").hidden);
  t.eq("the button shows the pick", t.text(line("anthropic").querySelector(".mbtn")), "Sonnet 5.5");
  t.click("setGo");
  await t.until("saved without a trial", () => t.count("settings_set") === 1);
  t.eq("what's saved", JSON.stringify(t.sent("settings_set")[0]), JSON.stringify({ op: "settings_set", provider: "anthropic", build_model: "claude-sonnet-5-5" }));
  t.eq("no trial", t.count("connect"), 0);
  await t.until("home", () => t.vis("home"));
});

PC.test("ownkey", "Remove asks, then removes; the key in use hands over to our AI", twoKeys, async t => {
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click(line("anthropic").querySelector(".act"));
  t.ok("it asks first", t.vis("rmVeil"));
  t.eq("what it asks", t.text("rmTitle"), "Remove your Anthropic key from OpenVaffel?");
  t.eq("what happens", t.text("rmSub"), "Apps you made keep working. To build with Anthropic again, add the key again.");
  t.eq("Cancel has focus", document.activeElement, t.$("rmCancel"));
  t.click("rmCancel");
  t.ok("Cancel closes it", !t.vis("rmVeil"));
  t.eq("nothing removed", t.count("key_remove"), 0);
  t.click(line("anthropic").querySelector(".act"));
  t.key(document.body, "Escape");
  t.ok("Escape closes it too", !t.vis("rmVeil"));
  t.click(line("anthropic").querySelector(".act"));
  t.click("rmGo");
  await t.until("removes it", () => t.count("key_remove") === 1);
  t.eq("which key", t.sent("key_remove")[0].provider, "anthropic");
  await t.until("the sheet closes", () => !t.vis("rmVeil"));
  await t.until("its card goes", () => !line("anthropic"));
  t.ok("the other stays", !!line("openrouter"));
  t.eq("says what happened", t.text("cs"), "Your Anthropic key is removed. Our AI builds your apps now.");
  t.eq("our AI builds", t.W.provider, "openvaffel");
  t.click("pBack");
  t.eq("the chip says so", t.text("pillText"), "Free · 3 builds to start, then 1 a day");
});

PC.test("ownkey", "removing a key not in use switches nothing", twoKeys, async t => {
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click(line("openrouter").querySelector(".act"));
  t.click("rmGo");
  await t.until("removed", () => !line("openrouter"));
  t.eq("no switch said", t.text("cs"), "Your OpenRouter key is removed.");
  t.eq("still Anthropic", t.W.provider, "anthropic");
  t.ok("the last key is still a card", !!line("anthropic"));
});

PC.test("ownkey", "Remove that fails keeps the key and says why", twoKeys, async t => {
  PCSTUB.fail("key_remove", "Anthropic's key is still set elsewhere, so it stays in use");
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  t.click(line("anthropic").querySelector(".act"));
  t.click("rmGo");
  await t.until("says why", () => t.text("cs") === "Anthropic's key is still set elsewhere, so it stays in use");
  t.ok("as a problem", t.$("cs").classList.contains("bad"));
  t.ok("the card stays", !!line("anthropic"));
  t.ok("the sheet closed", !t.vis("rmVeil"));
});

PC.test("ownkey", "the remove sheet can't be cancelled while it removes", twoKeys, async t => {
  t.click("pill");
  await t.wait(() => t.vis("setup"));
  PCSTUB.hold("key_remove");
  t.click(line("anthropic").querySelector(".act"));
  t.click("rmGo");
  await t.wait(() => PCSTUB.held("key_remove").length === 1);
  t.ok("Remove is held", t.$("rmGo").disabled);
  t.click("rmCancel");
  t.ok("Cancel waits", t.vis("rmVeil"));
  t.click("rmGo");
  await t.settle(100);
  t.eq("one removal only", t.count("key_remove"), 1);
  PCSTUB.release("key_remove");
  await t.until("then it closes", () => !t.vis("rmVeil"));
});

PC.test("ownkey", "a model not in the list is named from its id", W => { W.keys.add("openrouter"); W.provider = "openrouter"; W.build_model = "openai/gpt-6.2-sol"; }, async t => {
  await t.until("the chip", () => t.text("pillText").startsWith("Your OpenRouter key"));
  t.eq("GPT-6.2 Sol", t.text("pillText"), "Your OpenRouter key · GPT-6.2 Sol");
  t.eq("each name tidied", ["deepseek/deepseek-v4.1-flash-1017", "z-ai/glm-5.4", "minimax/minimax-m4", "moonshotai/kimi-k3.1-pro", "x:y"].map(m => t.page("nice")(m)).join(" | "),
    "DeepSeek V4.1 Flash 1017 | GLM-5.4 | MiniMax M4 | Kimi K3.1 Pro | X");
});
