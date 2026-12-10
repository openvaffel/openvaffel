// AI on this computer: Ollama (or LM Studio...) found with its models, or how to get it.
const localCard = () => document.querySelector('#opts > .opt[data-v="local"]');

PC.test("local", "Ollama found: its models in a menu, a coder picked", W => { PCSTUB.firstRun(); W.local.ollama = { up: true, models: ["llama3.2", "qwen2.5-coder:7b", "gpt-oss:120b-cloud"] }; }, async t => {
  await t.wait(() => t.vis("setup"));
  await t.until("it looked for every local server", () => ["ollama", "lmstudio", "vllm"].every(p => t.sent("models").some(r => r.provider === p)));
  t.click(localCard());
  t.ok("the dropdown", t.vis("detLocal"));
  await t.until("what it found (cloud models left out)", () => t.text("olFound") === "Ollama · 2 models");
  t.eq("a coding model picked", t.text("olPick"), "qwen2.5-coder:7b");
  t.eq("what to expect", t.text("olNote"), "Builds simpler apps, and takes longer.");
  t.eq("the button", t.text("setGo"), "Continue");
  t.ok("no Download Ollama", !t.vis("setGet") && !t.vis("setAlt"));
  t.click("olPick");
  const items = [...document.querySelectorAll("#olModel [role=menuitemradio]")].map(b => b.textContent);
  t.eq("the menu lists them", items.join(", "), "llama3.2, qwen2.5-coder:7b");
  t.click([...document.querySelectorAll("#olModel [role=menuitemradio]")][0]);
  t.eq("a pick shows", t.text("olPick"), "llama3.2");
  t.click("setGo");
  await t.until("it's tried", () => t.count("connect") === 1);
  t.eq("with that model", JSON.stringify(t.sent("connect")[0]), JSON.stringify({ op: "connect", provider: "ollama", model: "llama3.2", key: "" }));
  await t.until("then home", () => t.vis("home"));
  t.eq("the chip", t.text("pillText"), "On this computer · llama3.2");
});

PC.test("local", "no Ollama: Check again and Download Ollama", W => PCSTUB.firstRun(), async t => {
  await t.wait(() => t.vis("setup"));
  t.click(localCard());
  await t.until("says what it needs", () => t.text("olFound") === "OpenVaffel needs Ollama to run AI on this computer.");
  t.eq("and what to do", t.text("olNote"), "Ollama is a free app. Install it and open it once.");
  t.ok("Check again", t.vis("setAlt") && t.text("setAlt") === "Check again");
  t.ok("Download Ollama", t.vis("setGet") && t.text("setGet") === "Download Ollama");
  t.eq("to Ollama's page", t.$("setGet").href, "https://ollama.com/download");
  t.ok("no Continue", !t.vis("setGo"));
  const asked = t.count("models");
  t.W.local.ollama = { up: true, models: ["llama3.2"] };
  t.click("setAlt");
  await t.until("Check again looks again", () => t.text("olFound") === "Ollama · 1 model");
  t.ok("asked again", t.count("models") > asked);
  t.ok("now Continue", t.vis("setGo") && !t.vis("setGet") && !t.vis("setAlt"));
});

PC.test("local", "Ollama open with no models", W => { PCSTUB.firstRun(); W.local.ollama = { up: true, models: [] }; }, async t => {
  await t.wait(() => t.vis("setup"));
  t.click(localCard());
  await t.until("says it has no AI yet", () => t.text("olFound") === "Ollama is open, but has no AI yet.");
  t.eq("what to do", t.text("olNote"), "Get one in Ollama, then check again.");
  t.eq("the button checks again", t.text("setGo"), "Check again");
  t.ok("no download", !t.vis("setGet"));
});

PC.test("local", "while looking, the button waits", W => { PCSTUB.firstRun(); PCSTUB.hold("models"); }, async t => {
  await t.wait(() => t.vis("setup"));
  t.click(localCard());
  t.eq("Looking…", t.text("olFound"), "Looking…");
  t.ok("the button is held", t.$("setGo").disabled);
  PCSTUB.release("models");
  await t.until("then it's free", () => t.text("olFound") !== "Looking…");
});

PC.test("local", "a model that doesn't answer says so", W => { PCSTUB.firstRun(); W.local.ollama = { up: true, models: ["llama3.2"] }; }, async t => {
  PCSTUB.on("connect", { ok: { connected: false, message: "Ollama isn't answering." } });
  await t.wait(() => t.vis("setup"));
  t.click(localCard());
  await t.wait(() => t.text("olFound") === "Ollama · 1 model");
  t.click("setGo");
  await t.until("the reason under the menu", () => t.text("olMsg") === "Ollama isn't answering.");
  t.ok("still on the page", t.vis("setup"));
});
