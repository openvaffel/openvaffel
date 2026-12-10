#!/usr/bin/env node
// The Gallery's review queue, for its owner: list what waits, download a
// sending to look at, approve or reject it. Node 20, nothing to install.
// README.md says how to get the admin token and what to do after approving.
//
//   OPENVAFFEL_ADMIN_TOKEN=... node tools/gallery-review/review.mjs list
//   ... review.mjs get <submission>
//   ... review.mjs approve <submission>
//   ... review.mjs reject <submission> <reason>
//
// The token is read from the environment only, never from the arguments
// (they show in `ps` and in the shell's history), and is sent only to the
// account server: `https://`, or `http://` on this computer, never through
// a redirect.

import { mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

export const DEFAULT_BASE = 'https://api.openvaffel.com';

const USAGE = `Usage, with OPENVAFFEL_ADMIN_TOKEN set:
  review.mjs list                        what waits for review, oldest first
  review.mjs get <submission>            download its file, icon and screenshot to look at
  review.mjs approve <submission>        list it in the Gallery
  review.mjs reject <submission> <why>   refuse it; the maker sees why
OPENVAFFEL_API names another account server (default ${DEFAULT_BASE}).`;

/** A refusal to show as it is, with no stack. */
export class Said extends Error {}

/** The server's address: https, or http on this computer only; no trailing slash. */
export function checkBase(raw) {
  let u;
  try {
    u = new URL(raw);
  } catch {
    throw new Said(`OPENVAFFEL_API isn't an address: ${raw}`);
  }
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(u.hostname);
  if (!(u.protocol === 'https:' || (u.protocol === 'http:' && local)))
    throw new Said('OPENVAFFEL_API must start with https:// (http:// only for this computer).');
  if (u.username || u.password || u.search || u.hash || (u.pathname !== '/' && u.pathname !== ''))
    throw new Said('OPENVAFFEL_API must be just the server, like https://api.openvaffel.com');
  return u.origin;
}

/** A session as the server makes them: 64 lowercase hex characters. */
export function checkToken(raw) {
  if (!raw) throw new Said('Set OPENVAFFEL_ADMIN_TOKEN to an admin session (README.md says how to get one).');
  const t = raw.trim();
  if (!/^[0-9a-f]{64}$/.test(t)) throw new Said("OPENVAFFEL_ADMIN_TOKEN doesn't look like a session (64 lowercase hex characters).");
  return t;
}

/** A submission's id: 24 lowercase hex characters. */
export function checkId(raw) {
  if (typeof raw !== 'string' || !/^[0-9a-f]{24}$/.test(raw)) throw new Said(`A submission id is 24 lowercase hex characters, as \`list\` shows it.`);
  return raw;
}

/** One call to the account server: the answer, or a `Said` with the server's words. */
async function call(base, token, method, path, body) {
  const headers = { authorization: `Bearer ${token}` };
  if (body !== undefined) headers['content-type'] = 'application/json';
  let res;
  try {
    res = await fetch(base + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), redirect: 'manual' });
  } catch (e) {
    throw new Said(`Couldn't reach ${base}: ${e.cause?.code ?? e.message}`);
  }
  if (res.status >= 300 && res.status < 400) {
    await res.body?.cancel();
    throw new Said(`${base} answered with a redirect (${res.status}); the token is never sent on.`);
  }
  if (!res.ok) {
    let msg = '';
    try {
      const j = await res.json();
      msg = typeof j?.error?.message === 'string' ? j.error.message : '';
    } catch {
      // Not JSON: the status says it.
    }
    throw new Said(`The server refused (${res.status})${msg ? ': ' + msg : '.'}`);
  }
  return res;
}

const NEXT = (base) => `Next: the Gallery on openvaffel.com is a static site, and the app reads its catalog from there.
Regenerate the site's Gallery from the server's catalog (${base}/explore/index.json)
and deploy the site. Until then, the app and the website don't show this change.`;

/** A picture's file name by its first bytes, never by what the server calls it. */
function shotName(b) {
  if (b.length >= 8 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47) return 'screenshot.png';
  if (b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return 'screenshot.jpg';
  return 'screenshot.bin';
}

function describe(s) {
  const l = s.listing ?? {};
  const powers = (l.powers ?? []).join(', ') || 'none';
  const read = s.detected_powers == null ? " (the code couldn't be read: the maker's list stands)" : '';
  return [
    `${s.id}  ${l.name ?? '?'}  (${s.app}) by ${s.maker ?? 'unknown'}`,
    `  ${l.tagline ?? ''}`,
    `  ${l.category ?? '?'} · ${l.licence ?? '?'} · ${Math.ceil((s.size ?? 0) / 1024)} KB · sent ${new Date(s.created_at).toISOString().slice(0, 16).replace('T', ' ')} UTC`,
    `  permissions: ${powers}${read}`,
    ...(l.remixed_from ? [`  a remix of ${l.remixed_from}`] : []),
  ].join('\n');
}

/**
 * Runs one command. `env` gives the token and server; `print` gets each line
 * of output. Returns the folder `get` wrote, if any.
 */
export async function main(args, env = process.env, print = console.log) {
  const [cmd, id, ...rest] = args;
  if (!['list', 'get', 'approve', 'reject'].includes(cmd ?? '')) throw new Said(USAGE);
  const base = checkBase(env.OPENVAFFEL_API || DEFAULT_BASE);
  const token = checkToken(env.OPENVAFFEL_ADMIN_TOKEN);
  if (cmd === 'list') {
    if (id !== undefined) throw new Said(USAGE);
    const { submissions } = await (await call(base, token, 'GET', '/v1/admin/submissions')).json();
    if (!submissions?.length) return print('Nothing waits for review.');
    print(`${submissions.length} waiting for review, oldest first:\n`);
    for (const s of submissions) print(describe(s) + '\n');
    return print('Look at one with: review.mjs get <submission>');
  }
  const sid = checkId(id);
  if (cmd === 'get') {
    if (rest.length) throw new Said(USAGE);
    const { submissions } = await (await call(base, token, 'GET', '/v1/admin/submissions')).json();
    const s = (submissions ?? []).find((x) => x.id === sid);
    if (!s) throw new Said(`${sid} isn't waiting for review.`);
    const dir = await mkdtemp(join(tmpdir(), `openvaffel-review-${sid}-`));
    await writeFile(join(dir, 'listing.json'), JSON.stringify(s, null, 2) + '\n');
    for (const [which, fixed] of [['file', 'app.vaffel'], ['icon', 'icon.svg'], ['screenshot', null]]) {
      const bytes = new Uint8Array(await (await call(base, token, 'GET', `/v1/admin/submissions/${sid}/${which}`)).arrayBuffer());
      await writeFile(join(dir, fixed ?? shotName(bytes)), bytes);
    }
    print(describe(s));
    print(`\nIn ${dir}: listing.json, app.vaffel, icon.svg and the screenshot.`);
    print('Open the .vaffel with OpenVaffel to read its code before saving it as an app.');
    return dir;
  }
  if (cmd === 'approve') {
    if (rest.length) throw new Said(USAGE);
    const { app } = await (await call(base, token, 'POST', `/v1/admin/submissions/${sid}/approve`)).json();
    print(`Approved: ${app?.name ?? '?'} (${app?.id ?? '?'}) is in the server's catalog as version ${app?.version ?? '?'}.`);
    return print('\n' + NEXT(base));
  }
  const reason = rest.join(' ').trim();
  if (!reason) throw new Said('Say why it was rejected: review.mjs reject <submission> <reason>. The maker sees it.');
  if (reason.length > 500) throw new Said('Keep the reason to 500 characters.');
  await call(base, token, 'POST', `/v1/admin/submissions/${sid}/reject`, { reason });
  print(`Rejected ${sid}. The maker sees: ${reason}`);
  print('Nothing changes in the Gallery.');
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main(process.argv.slice(2)).catch((e) => {
    console.error(e instanceof Said ? e.message : e);
    process.exitCode = 1;
  });
}
