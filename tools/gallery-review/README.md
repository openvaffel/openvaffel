# Gallery review

Every app someone publishes from OpenVaffel ("Publish to Gallery…" on its tile) waits in a review queue on the account server. It shows in the Gallery only after the Gallery's owner approves it. This tool is how the owner does that, from a terminal. It needs Node 20 and nothing else.

```sh
export OPENVAFFEL_ADMIN_TOKEN=…            # see "The admin token" below
node tools/gallery-review/review.mjs list                 # what waits, oldest first
node tools/gallery-review/review.mjs get <submission>     # download it to look at
node tools/gallery-review/review.mjs approve <submission>
node tools/gallery-review/review.mjs reject <submission> "It opens to a blank page."
```

- `list` shows each sending: its id, name, listing id, maker, category, licence, size, and the permissions it asks for (read from its code by the server).
- `get` puts the sending's `listing.json`, `app.vaffel`, `icon.svg` and screenshot in a new temporary folder and prints where. Open the `.vaffel` with OpenVaffel: its sheet shows the code before anything is installed. The files are named by the tool, never by the server.
- `approve` lists it in the server's catalog as the app's next version.
- `reject` needs a reason (at most 500 characters). The maker sees it in OpenVaffel.

`OPENVAFFEL_API` names another account server, such as a local one (`http://localhost:8787`). The tool talks only to `https://` addresses, or `http://` on this computer, and never follows a redirect with the token.

## The admin token

The token is an ordinary session of an account whose @handle is in the server's `ADMIN_HANDLES` (`server/wrangler.toml`; `isAdmin` in `server/src/profile.ts`). How that handle is claimed is in the server README, under "First admin".

The tool reads it only from `OPENVAFFEL_ADMIN_TOKEN`, never from its arguments, which other programs and the shell's history can see. To get one, sign in with that account's email:

```sh
curl -s https://api.openvaffel.com/v1/auth/start -H 'content-type: application/json' -d '{"email":"you@example.com"}'
# the email has a 6-digit code
curl -s https://api.openvaffel.com/v1/auth/verify -H 'content-type: application/json' -d '{"email":"you@example.com","code":"123456"}'
```

The second answer's `session` is the token. Keep it like a password: anyone with it can approve apps. It lasts until it goes unused for `SESSION_IDLE_DAYS` (365 by default) or is signed out. To end it:

```sh
curl -s -X POST https://api.openvaffel.com/v1/auth/signout -H "authorization: Bearer $OPENVAFFEL_ADMIN_TOKEN"
```

## After approving: the site

Approving updates the server's catalog (`https://api.openvaffel.com/explore/index.json` and the files beside it). The Gallery people see is somewhere else: OpenVaffel and the website read the catalog from openvaffel.com (`CATALOG` in `core/src/explore.rs`), a static site made by a separate tool that isn't in this repo.

So after approving, two steps are still done by hand:

1. Regenerate the site's Gallery from the server's catalog.
2. Deploy the site.

Until then, the approved app doesn't show in OpenVaffel or on the website. A rejection changes nothing there.

## Tests

```sh
node --test tools/gallery-review/review.test.mjs
```

They run the tool against a stand-in server on this computer.
