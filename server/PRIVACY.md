# What the account server keeps

OpenVaffel needs no account to make apps with your own key or a local model.
You need an account to get apps from Explore, to build with OpenVaffel's own
model, to publish to Explore, and for Pro. For those, the server keeps only
the following.

**Your account**
- Your email address, to send sign-in codes. It is never shown to anyone.
- The name and @handle you choose. Explore shows them as the maker of the apps you publish.
- What you have left to spend on OpenVaffel's model, your plan (Free or Pro), and when a paid period ends.
- For Pro: Paddle's ids for you as a customer and for your subscription, and the subscription's status. Paddle handles your payment details. We never see your card.
- Three counters: how many builds you have made and the last day you used the model (only for overall daily numbers), and the id of your last build and when it started (also to let a build that has started finish).

**Signing in**
- A sign-in code is kept only as a keyed hash, for 10 minutes or until it is used.
- A session is kept only as a hash of its token, until you sign out, sign out everywhere, or don't use it for a year.
- To limit how often codes are asked for and tried, a keyed hash of your email address is kept in a rate-limit counter until its window ends (an hour or a day).
- So that the free sign-up budget is given once per mailbox, a keyed hash of your mailbox (your address without a `+tag`, and for Gmail without dots) is kept, also after you delete your account. It can't be turned back into the address.

**Your network address**
- It is used only to limit how often codes can be asked for and tried. It is kept only as a keyed hash inside a rate-limit counter, and the counter is deleted when its window ends (an hour or a day). Nothing else records it.

**Explore**
- **Gets.** When you get an app, we record your account, the app, and the day, once per day per app. This lets the maker see how many accounts got their app, and lets us count gets. You can see your own gets in the app.
- **Publishing.** For an app you publish, we keep its file, icon, screenshot and listing, and they are public once approved. Submissions waiting for review, and the reasons for decisions, are seen only by you and the reviewers.
- **Reports.** A report of an app keeps your account, the app, your reason and when you sent it. Only reviewers see reports.

**Using OpenVaffel's model**
- Your prompts and the model's answers pass through to the model provider. They are not stored here.
- We count the tokens each call used, to charge its cost to your budget.
- Daily numbers for everyone together (accounts made, active accounts, builds, cost, gets) are counted per day. They never name anyone.

**Deleting your account**
- When you delete your account, its sessions, gets, reports and submissions are removed too.
- Your apps leave Explore. Their ids stay reserved so that no one else can reuse them, but they are no longer tied to you.
- A record that a Paddle event was handled is kept. It holds only Paddle's event id and when it was handled.
- Your @handle is kept as retired, without anything linking it to you, so no one else can take it and pass as you.
- If you have Pro, cancel it first.

**Logs**
- The server's host keeps its own error lines for a few days. They never include prompts, answers, codes, email addresses or network addresses. Per-request logs, which would hold network addresses, are turned off.
