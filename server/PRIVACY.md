# What the account server keeps

OpenVaffel needs no account to make apps with your own key or a local model.
You need an account to get apps from the Gallery, to build with OpenVaffel's own
model, to publish to the Gallery, and for Pro. For those, the server keeps only
the following.

**Your account**
- Your email address, to send sign-in codes. It is never shown to anyone.
- The name and @handle you choose. The Gallery shows them as the maker of the apps you publish.
- What you have left to spend on OpenVaffel's model (for Pro, the month's cost limit), your plan (Free or Pro), and when a paid period ends.
- For Pro: Paddle's ids for you as a customer and for each of your subscriptions, and each subscription's status, period and scheduled cancellation. Paddle handles your payment details. We never see your card.
- For the overall daily numbers and to let a started build finish: how many builds you have made, the last day you used the model, and the id of your last build and when it started.
- For Pro, to count the month's builds: each build's id, the paid period it was in, whether it used the best model, what it may still cost and when it started. A period's rows are deleted at the daily sweep once the next period has begun (or Pro has ended), and when you delete your account.
- While a call to OpenVaffel's model runs: its id, your account and when it started, so no more than two run at once. The row goes when the call ends (or at the daily sweep, if it was cut off).

**Signing in**
- A sign-in code is never kept. A random seed it is made from (unusable without the server's secret), a keyed hash of the network that asked for it, and a count of wrong tries are kept for 10 minutes or until a code is used, then deleted when next looked at or at the daily sweep.
- If you sign in with Google or Apple: which one, and its id for you (`sub`), so you get the same account next time. The email it gives is kept as your account's email (with Apple it may be a private relay address). While a sign-in is under way, the server keeps for at most 10 minutes a hash of its state, a random nonce, and the challenge your app sent. Then the one-time code that brings it to the app is kept, as a hash, for at most 2 minutes. These rows are deleted once used or at the daily sweep. Nothing else from Google or Apple is kept (not your name, not their tokens).
- A session is kept only as a hash of its token, until you sign out, sign out everywhere, or don't use it for a year (then deleted when next used, or at the daily sweep).
- To limit how often codes are asked for and tried, a keyed hash of your email address is kept in a rate-limit counter until its window ends (an hour or a day).
- So that the free sign-up budget is given once per mailbox, a keyed hash of your mailbox (your address without a `+tag`, and for Gmail without dots) is kept, also after you delete your account. It can't be turned back into the address.
- Today's free budget is kept per mailbox the same way: the keyed hash, the day and what is left. Rows from before yesterday are deleted at the daily sweep, unless they went below zero (a build finishing), which comes off a later day; also after you delete your account, so deleting it doesn't give a new day's budget.

**Your network address**
- It is used only to limit how often codes can be asked for and tried, Google or Apple sign-ins started and finished, and hearts and reports sent from the Gallery's web pages (for IPv6, only its first half, the network). It is kept only as a keyed hash: inside a rate-limit counter, deleted when its window ends (at most a day), when that key is next counted, or at the daily sweep; and on a sign-in code it asked for, deleted with the code (at most 10 minutes). Nothing else records it.

**Gallery**
- **Gets.** When you get an app, we record your account, the app, and the day, once per day per app. This lets the maker see how many accounts got their app, and lets us count gets. You can see your own gets in the app.
- **Publishing.** For an app you publish, we keep its file, icon, screenshot and listing, and they are public once approved. Submissions waiting for review, and the reasons for decisions, are seen only by you and the reviewers.
- **Reports.** A report of an app keeps your account, the app, your reason and when you sent it. Only reviewers see reports.
- **Hearts and reports on the Gallery's web pages** need no account. The page keeps a random id in your browser (in its local storage) and sends it with a heart or a report; the server keeps only a keyed hash of that id, so there is one heart and one report per browser and app. A heart keeps the app, the hash and when; hearts are kept until taken back (or taken off by a reviewer, as when many came from one place at once). A report keeps the app, the hash, the reason you picked, your note (at most 500 characters) and when; reports are deleted after a year at the daily sweep. Only reviewers see reports. Clearing your browser's storage gives it a new id.

**Using OpenVaffel's model**
- Your prompts and the model's answers pass through to the model provider. They are not stored here.
- We count the tokens each call used, to charge its cost to your budget.
- Daily numbers for everyone together (accounts made, active accounts, builds, cost, gets) are counted per day. They never name anyone.

**Deleting your account**
- When you delete your account, its sessions, its ties to Google or Apple, gets, reports, submissions, sign-in code and running calls are removed too.
- Of each Paddle subscription it had, only Paddle's subscription id, its status and period are kept, so that later news of it from Paddle can be answered. Nothing on this server ties them to you any more (Paddle itself still knows whose subscription it was). They are kept for good, like the record of handled Paddle events.
- Your apps leave the Gallery. Their ids stay reserved so that no one else can reuse them, but they are no longer tied to you.
- A record that a Paddle event was handled is kept. It holds only Paddle's event id and when it was handled.
- Your @handle is kept as retired, without anything linking it to you, so no one else can take it and pass as you.
- If you have Pro, cancel it first (every subscription, if you bought it more than once).

**Logs**
- The server's host keeps its own error lines for a few days. They never include prompts, answers, codes, email addresses, network addresses, or text you chose (such as a model name or an app's listing). Per-request logs, which would hold network addresses, are turned off.
