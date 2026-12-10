// The routes. Every answer is JSON (except the model's stream and files);
// errors are {"error": {"code", "message"}}, the message fit to show.
//
//   POST   /v1/auth/start                {email}           mail a sign-in code
//   POST   /v1/auth/verify               {email, code}     a session for the code
//   GET    /v1/oauth/providers                             Google, Apple: which are set up
//   GET    /v1/oauth/:provider/start     ?challenge&state  the browser goes to the provider
//   GET    /v1/oauth/google/callback, POST /v1/oauth/apple/callback
//   POST   /v1/oauth/redeem              {code, verifier}  a session for the app's one-time code
//   POST   /v1/auth/signout                                end this session
//   POST   /v1/auth/signout-all                            end every session
//   GET    /v1/account                                     who, plan, builds left
//   DELETE /v1/account                                     delete everything kept
//   PUT    /v1/profile                   {name, handle}    name; handle once
//   POST   /v1/chat/completions                            the model (OpenAI-compatible)
//   GET    /v1/models                                      tiers this account may use
//   POST   /v1/checkout                                    a Paddle checkout for Pro
//   POST   /v1/billing/portal                              Paddle's customer portal (cancel, card, invoices)
//   POST   /v1/paddle/webhook                              Paddle's signed events
//   POST   /v1/explore/get               {id}              record a get, the listing
//   GET    /v1/explore/gets                                apps this account got
//   POST   /v1/apps                      multipart         publish (for review)
//   GET    /v1/apps/mine                                   my apps and sendings
//   DELETE /v1/apps/:id                                    take my app out of Explore
//   POST   /v1/apps/:id/report           {reason}          report an app
//   GET    /v1/admin/submissions                           the review queue
//   GET    /v1/admin/submissions/:id/(file|icon|screenshot)
//   POST   /v1/admin/submissions/:id/approve
//   POST   /v1/admin/submissions/:id/reject  {reason}
//   GET    /v1/admin/reports
//   DELETE /v1/admin/gallery/:id/hearts?from&to             take off hearts given in that time
//   GET    /v1/admin/stats?days=30                         daily numbers, everyone together
//   GET    /v1/admin/settings, PUT {free_daily_usd}        settings without a deploy
//   POST   /v1/admin/catalog/import      index.json        bring in the old catalog
//   GET    /explore/index.json, /explore/apps/…            the public catalog
//   GET    /v1/gallery/hearts                              every listed app's hearts (no account)
//   POST   /v1/gallery/:id/heart         {voter, on}       a browser's heart (no account)
//   POST   /v1/gallery/:id/report        {voter, reason, note}  a browser's report (no account)

import { deleteAccount, summary } from './account';
import { finishSignIn, sessionOf, signOut, signOutEverywhere, startSignIn } from './auth';
import { importIndex } from './catalog';
import { starterBudget } from './credits';
import type { Deps, Env } from './env';
import { getApp, myGets, report, reports, serve } from './explore';
import { dropHearts, gallery } from './gallery';
import { addressOf, allow } from './limits';

/** Checkouts one account may open in an hour. */
const CHECKOUTS_PER_HOUR = 20;
/** Customer portal links one account may ask for in an hour. */
const PORTALS_PER_HOUR = 20;
const HOUR = 3_600_000;
import { sendCode } from './mail';
import { callback, configured, PROVIDERS, redeem, start as oauthStart, type Provider } from './oauth';
import { applyEvent, checkout, isPro, portal, verifySignature, type PaddleEvent } from './paddle';
import { isAdmin, saveProfile } from './profile';
import { chatCompletions, models } from './proxy';
import { approve, mine, pending, pendingFile, reject, remove, submit } from './publish';
import { saveSettings, allSettings } from './settings';
import { bump, report as stats } from './stats';
import { dayOf, fail, json, readJson, readText } from './util';

const SIGN_IN_ERRORS: Record<string, [number, string]> = {
  bad_email: [400, "That doesn't look like an email address."],
  disposable_email: [400, "Throwaway email addresses can't make an account. Use one you keep."],
  too_many: [429, 'Too many tries. Wait a while and try again.'],
  mail_failed: [502, "The code couldn't be sent. Try again in a moment."],
  wrong_code: [400, "That code isn't right. Check the email and try again."],
  expired_code: [400, 'That code has expired or was tried too often. Ask for a new one.'],
};

const REDEEM_ERRORS: Record<string, [number, string]> = {
  bad_request: [400, 'Send {code, verifier}.'],
  expired_handoff: [400, 'That sign-in has expired or was used already. Try again.'],
  wrong_verifier: [400, "That sign-in was started somewhere else. Try again."],
  too_many: [429, 'Too many tries. Wait a while and try again.'],
};

const PROFILE_ERRORS: Record<string, [number, string]> = {
  bad_name: [400, "A name is one line of 1 to 35 characters, and can't pass for OpenVaffel."],
  bad_handle: [400, 'A handle is 3 to 20 lowercase letters, digits and _, starting with a letter, and not a reserved word or one that passes for OpenVaffel.'],
  handle_taken: [409, 'That handle is taken. Choose another.'],
  handle_fixed: [409, "A handle can't be changed once chosen."],
};

const signInError = (code: string) => fail(SIGN_IN_ERRORS[code]![0], code, SIGN_IN_ERRORS[code]![1]);

export async function handle(req: Request, env: Env, deps: Deps): Promise<Response> {
  const url = new URL(req.url);
  const path = url.pathname;
  const now = deps.now();
  const route = `${req.method} ${path}`;

  if (req.method === 'GET' && path.startsWith('/explore/')) return serve(env, path.slice('/explore/'.length));
  if (path.startsWith('/v1/gallery/')) return gallery(req, env, path, now);

  // Signed out. A browser posts JSON to another site only after asking it
  // first (CORS), which this server never allows for these: a page can't make
  // its visitors ask for sign-in mails or codes. The app always sends JSON.
  const plain = route === 'POST /v1/auth/start' || route === 'POST /v1/auth/verify' || route === 'POST /v1/oauth/redeem';
  if (plain && !isJsonBody(req)) return fail(415, 'bad_request', 'Send this as JSON.');

  // Signed out.
  switch (route) {
    case 'POST /v1/auth/start': {
      const body = await readJson(req);
      const r = await startSignIn(env, deps, body?.email, addressOf(req), (email, code) => sendCode(env, deps, email, code));
      return r.ok ? json({ sent: true }) : signInError(r.error);
    }
    case 'POST /v1/auth/verify': {
      const body = await readJson(req);
      const r = await finishSignIn(env, deps, body?.email, body?.code, addressOf(req), starterBudget(env));
      if (!r.ok) return signInError(r.error);
      if (r.created) await bump(env, dayOf(now), 'accounts_new');
      return json({ session: r.session, created: r.created, account: await summary(env, r.account, now) });
    }
    case 'POST /v1/paddle/webhook':
      return paddleWebhook(req, env, now);
    case 'GET /v1/oauth/providers':
      return json({ providers: PROVIDERS.filter((p) => configured(env, p)) });
    case 'POST /v1/oauth/redeem': {
      const r = await redeem(env, deps, await readJson(req), addressOf(req));
      if (!r.ok) return fail(REDEEM_ERRORS[r.error]![0], r.error, REDEEM_ERRORS[r.error]![1]);
      if (r.created) await bump(env, dayOf(now), 'accounts_new');
      return json({ session: r.session, created: r.created, account: await summary(env, r.account, now) });
    }
  }
  const oauth = /^\/v1\/oauth\/(google|apple)\/(start|callback)$/.exec(path);
  if (oauth) {
    const p = oauth[1] as Provider;
    if (oauth[2] === 'start' && req.method === 'GET') return oauthStart(env, deps, p, req, addressOf(req));
    // Google comes back with a GET, Apple with a form POST.
    if (oauth[2] === 'callback' && req.method === (p === 'apple' ? 'POST' : 'GET'))
      return callback(env, deps, p, req, addressOf(req), starterBudget(env));
  }

  // Signed in.
  const session = await sessionOf(env, req, now);
  if (!session) return fail(401, 'signed_out', 'Sign in to OpenVaffel to do this.');
  const a = session.account;
  const admin = isAdmin(env, a);

  switch (route) {
    case 'POST /v1/auth/signout':
      await signOut(env, session.tokenHash);
      return json({ ok: true });
    case 'POST /v1/auth/signout-all':
      await signOutEverywhere(env, a.id);
      return json({ ok: true });
    case 'GET /v1/account':
      return json(await summary(env, a, now));
    case 'DELETE /v1/account':
      // A running subscription (the one followed, or another paid for
      // meanwhile) would go on charging an account that is gone. One paused
      // or cancelled charges nothing, and doesn't stand in the way.
      if (
        (a.paddle_subscription && ['active', 'trialing', 'past_due'].includes(a.paddle_status ?? '') && !a.cancels_at) ||
        (await env.DB.prepare("SELECT 1 FROM subscriptions WHERE account_id = ? AND status IN ('active', 'trialing', 'past_due') AND cancels_at IS NULL")
          .bind(a.id)
          .first())
      )
        return fail(409, 'cancel_pro_first', 'Cancel OpenVaffel Pro first, then delete the account.');
      await deleteAccount(env, a, now);
      return json({ ok: true });
    case 'PUT /v1/profile': {
      const body = await readJson(req);
      if (!body) return fail(400, 'bad_request', 'Send {name, handle}.');
      const r = await saveProfile(env, a, body);
      if (!r.ok) return fail(PROFILE_ERRORS[r.error]![0], r.error, PROFILE_ERRORS[r.error]![1]);
      const fresh = (await sessionOf(env, req, now))!.account;
      return json(await summary(env, fresh, now));
    }
    case 'POST /v1/chat/completions':
      return chatCompletions(req, env, deps, a);
    case 'GET /v1/models':
      return models(env, a, now);
    case 'POST /v1/checkout':
      if (isPro(a, now) && !a.cancels_at) return fail(409, 'already_pro', 'You already have OpenVaffel Pro.');
      // Each one asks Paddle for a transaction: enough for a few tries, not a flood.
      if (!(await allow(env, `checkout:${a.id}`, CHECKOUTS_PER_HOUR, HOUR, now))) return fail(429, 'too_many', 'Too many tries. Wait a while and try again.');
      try {
        return json(await checkout(env, deps, a));
      } catch (e) {
        console.error(String(e));
        return fail(502, 'checkout_failed', "The checkout couldn't be opened. Try again in a moment.");
      }
    case 'POST /v1/billing/portal':
      // Only an account Paddle knows as a customer (it paid at least once) has a portal.
      if (!a.paddle_customer) return fail(404, 'no_subscription', 'This account has no Pro subscription to manage.');
      // Each one asks Paddle for a portal session: enough for a few tries, not a flood.
      if (!(await allow(env, `portal:${a.id}`, PORTALS_PER_HOUR, HOUR, now))) return fail(429, 'too_many', 'Too many tries. Wait a while and try again.');
      try {
        return json(await portal(env, deps, a));
      } catch (e) {
        console.error(String(e));
        return fail(502, 'portal_failed', "Pro's billing page couldn't be opened. Try again in a moment.");
      }
    case 'POST /v1/explore/get':
      return getApp(env, a, await readJson(req), now);
    case 'GET /v1/explore/gets':
      return myGets(env, a);
    case 'POST /v1/apps':
      return submit(env, a, req, now);
    case 'GET /v1/apps/mine':
      return mine(env, a);
  }

  const app = /^\/v1\/apps\/([a-z0-9-]{1,40})(\/report)?$/.exec(path);
  if (app && req.method === 'DELETE' && !app[2]) return remove(env, a, app[1]!, admin, now);
  if (app && req.method === 'POST' && app[2]) return report(env, a, app[1]!, await readJson(req), now);

  if (path.startsWith('/v1/admin/')) {
    if (!admin) return fail(403, 'not_admin', 'Only reviewers can do this.');
    if (route === 'GET /v1/admin/submissions') return pending(env);
    if (route === 'GET /v1/admin/reports') return reports(env);
    if (route === 'GET /v1/admin/stats') return stats(env, url, now);
    const hearts = /^\/v1\/admin\/gallery\/([^/]{1,40})\/hearts$/.exec(path);
    if (hearts && req.method === 'DELETE') return dropHearts(env, hearts[1]!, url);
    if (route === 'GET /v1/admin/settings') return json(await allSettings(env));
    if (route === 'PUT /v1/admin/settings') {
      const body = await readJson(req);
      if (!body || !(await saveSettings(env, body))) return fail(400, 'bad_request', 'Send known settings as numbers from 0 to 100, or null for the default.');
      return json(await allSettings(env));
    }
    if (route === 'POST /v1/admin/catalog/import') {
      const raw = await readText(req, 4 << 20);
      try {
        return json(await importIndex(env, raw === null ? null : JSON.parse(raw), now));
      } catch {
        return fail(400, 'bad_request', 'Send a format 1 index.json.');
      }
    }
    const sub = /^\/v1\/admin\/submissions\/([0-9a-f]{24})\/(file|icon|screenshot|approve|reject)$/.exec(path);
    if (sub && req.method === 'GET' && ['file', 'icon', 'screenshot'].includes(sub[2]!)) return pendingFile(env, sub[1]!, sub[2]!);
    if (sub && req.method === 'POST' && sub[2] === 'approve') return approve(env, sub[1]!, now);
    if (sub && req.method === 'POST' && sub[2] === 'reject') return reject(env, sub[1]!, (await readJson(req))?.reason, now);
  }
  return fail(404, 'not_found', 'No such route.');
}

async function paddleWebhook(req: Request, env: Env, now: number): Promise<Response> {
  const raw = await readText(req, 1 << 20);
  if (raw === null || !(await verifySignature(env.PADDLE_WEBHOOK_SECRET, req.headers.get('paddle-signature'), raw, Math.floor(now / 1000))))
    return fail(401, 'bad_signature', 'Not signed by Paddle.');
  let event: PaddleEvent;
  try {
    event = JSON.parse(raw) as PaddleEvent;
  } catch {
    return fail(400, 'bad_request', 'Not JSON.');
  }
  const result = await applyEvent(env, event, now);
  console.log('paddle', String(event.event_type), result);
  // No account yet, or no period known for a payment yet: Paddle retries later.
  if (result.startsWith('no period')) return fail(404, 'no_period', 'No billing period for this payment yet.');
  return result.startsWith('no account') ? fail(404, 'no_account', 'No account for this event yet.') : json({ ok: true, result });
}



/** The request says its body is JSON (`application/json`, any parameters). */
export function isJsonBody(req: Request): boolean {
  return (req.headers.get('content-type') ?? '').split(';')[0]!.trim().toLowerCase() === 'application/json';
}
