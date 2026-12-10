// Signing in: email and a code, or Google and Apple when the server has them.
const fromSettings = async (t, which = "acIn") => {
  t.click("pill");
  await t.wait(() => t.vis("setup") && t.vis(which));
  t.click(which);
  await t.wait(() => t.vis("signVeil"));
  await t.wait(() => PCSTUB.W.answered.some(a => a.op === "oauth_providers"));
  await t.settle();
};
const link = (t, l) => { t.W.inbox.push(l); return window.__shared(); };
const toCode = async (t, email = "ada@example.com") => {
  await t.wait(() => t.vis("siMail"));
  t.type("siEmail", email);
  t.click("siSend");
  await t.wait(() => t.vis("siCodeRow"));
};

PC.test("signin", "email, then the code, then signed in", null, async t => {
  await fromSettings(t);
  t.eq("the card's title", t.text("svTitle"), "Sign in");
  t.ok("no Google or Apple unless the server lists them", !t.vis("siGoogle") && !t.vis("siApple"));
  t.ok("straight to the email", t.vis("siMail") && !t.vis("siPick"));
  t.click("siSend");
  t.eq("an empty email isn't sent", t.text("siMsg"), "Type your email first.");
  t.eq("nothing sent", t.count("sign_in_start"), 0);
  t.type("siEmail", " ada@example.com ");
  t.key("siEmail", "Enter");
  await t.until("Enter sends the code", () => t.count("sign_in_start") === 1);
  t.eq("to the email typed", t.sent("sign_in_start")[0].email, "ada@example.com");
  await t.until("the code step", () => t.vis("siCodeRow") && !t.vis("siMail"));
  t.eq("its title", t.text("svTitle"), "Check your email");
  t.eq("where it went", t.text("svSub"), "Enter the 6-digit code we sent to ada@example.com.");
  t.ok("Send a new code and Use a different email", t.vis("siAgain") && t.vis("siBack"));
  t.type("siCode", "12a 3-45");
  t.eq("only digits stay", t.$("siCode").value, "12345");
  t.eq("five digits aren't sent", t.count("sign_in_verify"), 0);
  t.type("siCode", "1234567");
  t.eq("six at most", t.$("siCode").value, "123456");
  await t.until("the sixth digit signs in by itself", () => t.count("sign_in_verify") === 1);
  t.eq("with the email and code", JSON.stringify(t.sent("sign_in_verify")[0]), JSON.stringify({ op: "sign_in_verify", email: "ada@example.com", code: "123456" }));
  await t.until("then a name can be chosen (from Settings)", () => t.vis("siProf"));
  t.eq("its title", t.text("svTitle"), "Choose a name");
  t.click("siSave");
  t.eq("both are needed", t.text("siMsg"), "Fill in both, or choose Not now.");
  t.type("siName", "Ada");
  t.type("siHandle", "ada");
  t.click("siSave");
  await t.until("the name is saved", () => t.count("set_profile") === 1);
  await t.until("the card closes", () => !t.vis("signVeil"));
  await t.until("signed in from Settings, Our AI is set as with the button: home", () => t.vis("home") && !t.vis("setup"));
  t.eq("the chip counts builds", t.text("pillText"), "Our AI · Free · 3 builds left today");
  t.click("pill");
  await t.until("Settings show the account", () => t.text("acNow") === "ada@example.com");
  t.ok("with Sign out", t.vis("acOut"));
  t.ok("named now: no Choose a name", !t.vis("acName"));
});

PC.test("signin", "Not now skips the name", null, async t => {
  await fromSettings(t);
  await toCode(t);
  t.type("siCode", "123456");
  await t.wait(() => t.vis("siProf"));
  t.click("siLater");
  await t.until("signed in, card closed", () => !t.vis("signVeil"));
  await t.until("and home", () => t.vis("home"));
  t.eq("no profile sent", t.count("set_profile"), 0);
});

PC.test("signin", "a wrong code: the next six digits wait for Enter", null, async t => {
  await fromSettings(t);
  await toCode(t);
  t.type("siCode", "999999");
  await t.until("the wrong code is tried once", () => t.count("sign_in_verify") === 1);
  await t.until("and refused", () => /That code isn't right/.test(t.text("siMsg")));
  t.ok("as a problem", t.$("siMsg").classList.contains("bad"));
  t.type("siCode", "12345");
  t.type("siCode", "123456");
  await t.settle(150);
  t.eq("a corrected code doesn't go by itself", t.count("sign_in_verify"), 1);
  t.key("siCode", "Enter");
  await t.until("Enter sends it", () => t.count("sign_in_verify") === 2);
  await t.until("signed in", () => t.vis("siProf"));
});

PC.test("signin", "Send a new code is held while it sends", null, async t => {
  await fromSettings(t);
  await toCode(t);
  PCSTUB.hold("sign_in_start");
  t.click("siAgain");
  await t.wait(() => PCSTUB.held("sign_in_start").length === 1);
  t.click("siAgain");
  t.key("siAgain", "Enter");
  await t.settle(100);
  t.eq("pressed again while sending, nothing more is sent", t.count("sign_in_start"), 2);
  PCSTUB.release("sign_in_start");
  await t.until("says a new one went", () => t.text("siMsg") === "We sent a new code. It works for 10 minutes.");
  t.type("siCode", "123456");
  await t.until("and its six digits sign in by themselves", () => t.count("sign_in_verify") === 1);
});

PC.test("signin", "Send code is held while it sends", null, async t => {
  await fromSettings(t);
  await t.wait(() => t.vis("siMail"));
  PCSTUB.hold("sign_in_start");
  t.type("siEmail", "ada@example.com");
  t.click("siSend");
  t.ok("the button is held", t.$("siSend").disabled);
  t.click("siSend");
  await t.settle(100);
  t.eq("one request", t.count("sign_in_start"), 1);
  PCSTUB.release("sign_in_start");
  await t.until("then the code", () => t.vis("siCodeRow"));
});

PC.test("signin", "Google and Apple only when the server lists them", W => { W.oauth = ["google"]; }, async t => {
  await fromSettings(t);
  t.ok("the choices first", t.vis("siPick"));
  t.ok("Google", t.vis("siGoogle"));
  t.ok("no Apple (not listed)", !t.vis("siApple"));
  t.ok("email too", t.vis("siByMail"));
  t.click("siByMail");
  t.ok("the email step", t.vis("siMail"));
  t.ok("with a way back to the others", t.vis("siOther"));
  t.click("siOther");
  t.ok("back to the choices", t.vis("siPick"));
});

PC.test("signin", "Google: the browser, then the link back signs in", W => { W.oauth = ["google", "apple"]; }, async t => {
  await fromSettings(t);
  t.ok("both listed, both shown", t.vis("siGoogle") && t.vis("siApple"));
  t.click("siGoogle");
  await t.until("it asks the Helper to open the browser", () => t.count("oauth_start") === 1);
  t.eq("for Google", t.sent("oauth_start")[0].provider, "google");
  t.ok("waiting, with Cancel", t.vis("siWait") && t.vis("siWaitCancel"));
  t.eq("the card says where", t.text("svTitle"), "Finish in your browser");
  await link(t, "openvaffel://signin?state=s1&code=abc");
  await t.until("the link goes to the Helper", () => t.count("oauth_finish") === 1);
  await t.until("signed in: a name can be chosen", () => t.vis("siProf"));
  t.click("siLater");
  await t.until("then the card closes", () => !t.vis("signVeil"));
  t.ok("signed in", !!t.W.session);
});

PC.test("signin", "a stale sign-in link is let go", W => { W.oauth = ["google"]; }, async t => {
  await fromSettings(t);
  t.click("siGoogle");
  await t.wait(() => t.count("oauth_start") === 1);
  await link(t, "openvaffel://signin?state=other&code=abc");
  await t.until("a link for another sign-in is asked about", () => t.count("oauth_finish") === 1);
  await t.settle(100);
  t.ok("and ignored: still waiting", t.vis("siWait"));
  t.eq("with no error", t.text("siMsg"), "");
  t.ok("not signed in", !t.W.session);
  t.click("siWaitCancel");
  await t.until("Cancel tells the Helper", () => t.count("oauth_cancel") === 1);
  t.ok("back to the choices", t.vis("siPick"));
  await link(t, "openvaffel://signin?state=s1&code=abc");
  await t.settle(100);
  t.eq("a link after Cancel isn't even sent", t.count("oauth_finish"), 1);
  t.ok("still signed out", !t.W.session && t.vis("signVeil"));
});

PC.test("signin", "a sign-in link before any was asked for, with none waiting, stays quiet", null, async t => {
  await link(t, "openvaffel://signin?state=s1&code=abc");
  await t.until("it's offered to the Helper (OpenVaffel may have opened for it)", () => t.count("oauth_finish") === 1);
  await t.settle(100);
  t.ok("no card or error comes of it", !t.vis("signVeil") && t.text("s") === "");
  t.ok("not signed in", !t.W.session);
});

PC.test("signin", "the browser sign-in times out", W => { W.oauth = ["apple"]; }, async t => {
  await fromSettings(t);
  t.page("OAUTH_WAIT_MS = 150");
  t.click("siApple");
  await t.until("asked for Apple", () => t.sent("oauth_start").some(r => r.provider === "apple"));
  await t.until("it gives up and says so", () => t.text("siMsg") === "That took too long. Try again.", 10000);
  t.ok("back to the choices", t.vis("siPick"));
  t.eq("the Helper is told", t.count("oauth_cancel"), 1);
});

PC.test("signin", "a browser sign-in that can't start says why", W => { W.oauth = ["google"]; }, async t => {
  PCSTUB.fail("oauth_start", "OpenVaffel can't sign in with google.");
  await fromSettings(t);
  t.click("siGoogle");
  await t.until("the reason", () => t.text("siMsg") === "OpenVaffel can't sign in with google.");
  t.ok("back to the choices", t.vis("siPick") && !t.vis("siWait"));
});

PC.test("signin", "cancelled in the browser says so plainly", W => { W.oauth = ["google"]; }, async t => {
  await fromSettings(t);
  t.click("siGoogle");
  await t.wait(() => t.count("oauth_start") === 1);
  await link(t, "openvaffel://signin?state=s1&error=cancelled");
  await t.until("the Helper's words", () => t.text("siMsg") === "Sign-in was cancelled.");
  t.ok("not as an error", !t.$("siMsg").classList.contains("bad"));
  t.ok("back to the choices", t.vis("siPick"));
});

PC.test("signin", "stopped for another reason says it as a problem", W => { W.oauth = ["google"]; }, async t => {
  await fromSettings(t);
  t.click("siGoogle");
  await t.wait(() => t.count("oauth_start") === 1);
  await link(t, "openvaffel://signin?state=s1&error=no_email");
  await t.until("the Helper's words", () => t.text("siMsg") === "Google didn't share an email address. Try again, or continue with email.");
  t.ok("as a problem", t.$("siMsg").classList.contains("bad"));
});
