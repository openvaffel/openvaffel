// talk.html, the column: what a finished build cost and took, under it. On
// OpenVaffel's model in credits (`credits` in making.json, the story and the
// rounds: core/src/agent/turn.rs), on your own key in dollars; a server from
// before credits says no cost at all.
const done = (o = {}) => Object.assign({ phase: "done", kind: "new", request: "a tea timer", name: "Tea", summary: "A timer for tea.", started: 1000, now: 2000,
  plan: { summary: "A timer", parts: ["Timer"] }, part: 2, minutes: 3, model: "openvaffel" }, o);
const draft = (making, o = {}) => Object.assign({ mode: "making", name: "Tea", home: true, shown: true, story: [], moved: null, pending: false,
  rounds: [], rounds_size: 0, icon: null, first: "a tea timer", first_ended: null, prefill: null, making }, o);
const metas = () => [...document.querySelectorAll(".meta")].map(e => e.textContent.replace(/Show code$/, "").trim()).filter(Boolean);
const last = () => metas().pop() || "";

PC.test("talkcost", "our model: the cost in credits, one decimal", W => { W.talk = draft(done({ credits: 4.437 })); }, async t => {
  await t.until("the line shows", () => last() !== "");
  t.eq("model, time, credits", last(), "OpenVaffel's model · 3 min · 4.4 credits");
  t.ok("no dollars", !/\$/.test(last()), last());
});

PC.test("talkcost", "our best model: named so, in credits", W => { W.talk = draft(done({ model: "openvaffel-best", credits: 18.26 })); }, async t => {
  await t.until("the line shows", () => last() !== "");
  t.eq("the best model's line", last(), "OpenVaffel's best model · 3 min · 18.3 credits");
});

PC.test("talkcost", "credits: under one, exactly one, and tiny", W => { W.talk = draft(done({ credits: 0.3 })); }, async t => {
  await t.until("the line shows", () => last() !== "");
  t.eq("0.3 credits", last(), "OpenVaffel's model · 3 min · 0.3 credits");
  for (const [c, want] of [[1, "1 credit"], [1.04, "1 credit"], [0.96, "1 credit"], [1.06, "1.1 credits"], [5, "5 credits"], [20, "20 credits"], [0.01, "under 0.1 credits"], [0, "0 credits"]])
    t.eq(c + " reads " + want, t.page("creditCost(" + c + ")"), want);
  t.eq("not a number: nothing", t.page("creditCost('4')") + t.page("creditCost(null)") + t.page("creditCost(-1)"), "");
});

PC.test("talkcost", "your own key: dollars, as before", W => { W.talk = draft(done({ model: "claude-sonnet-5-5", usd: 0.44 })); }, async t => {
  await t.until("the line shows", () => last() !== "");
  t.eq("model, time, dollars", last(), "Claude Sonnet 5.5 · 3 min · $0.44");
});

PC.test("talkcost", "a server from before credits: no cost, never 0", W => { W.talk = draft(done()); }, async t => {
  await t.until("the line shows", () => last() !== "");
  t.eq("model and time only", last(), "OpenVaffel's model · 3 min");
});

PC.test("talkcost", "an earlier round keeps its credits", W => {
  W.talk = draft(done({ request: "louder", started: 3000, credits: 1.2 }), { rounds: [done({ credits: 4.4 })], rounds_size: 1 });
}, async t => {
  await t.until("both lines show", () => metas().length >= 2);
  t.ok("the earlier round's", metas().includes("OpenVaffel's model · 3 min · 4.4 credits"), JSON.stringify(metas()));
  t.eq("this round's", last(), "OpenVaffel's model · 3 min · 1.2 credits");
});

PC.test("talkcost", "a saved app's story: each change in credits or dollars", W => {
  W.talk = { mode: "app", name: "Tea", home: true, shown: true, moved: null, pending: false, rounds: [], rounds_size: 0, icon: null, first: null, first_ended: null, prefill: null, making: null,
    story: [{ kind: "new", request: "a tea timer", summary: "A timer.", t: 1, minutes: 3, credits: 4.4 },
            { kind: "change", request: "louder", summary: "Louder.", t: 2, minutes: 2, usd: 0.12 },
            { kind: "change", request: "blue", summary: "Blue.", t: 3, minutes: 1 }] };
}, async t => {
  await t.until("the story shows", () => metas().length >= 3);
  t.eq("each change's line", JSON.stringify(metas().slice(0, 3)), JSON.stringify(["3 min · 4.4 credits", "2 min · $0.12", "1 min"]));
});
