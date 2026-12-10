# The Gallery catalog format (version 1)

The Gallery is a list of apps anyone can install. In this first version it is
static files served with openvaffel.com: one `index.json`, and beside it each
app's file, icon and screenshot. OpenVaffel's Gallery view and the site's
Gallery pages both read the same `index.json`. A later server can answer
with the same shape, so neither side needs to change.

```
explore/
  index.json
  apps/<id>/<version>.vaffel
  apps/<id>/<version>.png      screenshot, PNG or JPEG (.jpg), 3:2, at most 4 MB
  apps/<id>/icon.svg
```

## index.json

```json
{
  "format": 1,
  "updated": "2026-12-09",
  "apps": [
    {
      "id": "habit-grid",
      "name": "Habit Grid",
      "tagline": "One square a day for each habit.",
      "description": "A longer text, plain, a few sentences.",
      "category": "Productivity",
      "maker": "OpenVaffel",
      "licence": "MIT",
      "version": 1,
      "published": "2026-12-09",
      "powers": ["notifications"],
      "file": "apps/habit-grid/1.vaffel",
      "sha256": "…64 hex characters…",
      "size": 48213,
      "icon": "apps/habit-grid/icon.svg",
      "screenshot": "apps/habit-grid/1.png"
    }
  ]
}
```

- **Paths** are relative to `index.json`.
- **`id`** is lowercase letters, digits and `-`, at most 40 characters. It never changes for an app.
- **`version`** is a whole number that goes up with each published version.
- **`powers`** are the permissions the app may ask for: `internet`, `folder`, `notifications`, `menu-bar`, `shortcuts`, `overlay` (the names in runner/src/powers/mod.rs `KNOWN`). `full` is never allowed, because a shared app can't have full access. An installed Gallery app is refused any permission not on its list, as long as its code is the published code.
- **`sha256`** is the hash of the `.vaffel` file. OpenVaffel checks it before installing.
- **Order** is the catalog owner's: the first app is the one featured. Publishing a new version keeps its place; a new app goes last.
- **`size`** is at most 25 MiB (26,214,400 bytes), the most the host serves as one file.
- **Text fields** are plain text, not HTML, one line each (no control characters). Limits: `name` 60 characters, `tagline` 100, `description` 1,000 (may be empty), `category` 30, `maker` 60, `licence` 40, `published` 40 (written YYYY-MM-DD).
- **`icon`** is plain SVG drawing, checked against an allowlist of elements and attributes when published (core `explore::icon_is_inert`, `ICON_ELEMENTS`, `ICON_ATTRIBUTES`, `ICON_FUNCTIONS`): no `\` in attribute values, and the only functions are `url(#id)`, colours and transforms.
- **What a reader does with fields:**
  - It ignores fields it doesn't know.
  - It skips an app whose required fields are missing or invalid.
  - It refuses a `format` newer than it understands.

## What an installed Gallery app records

In its `app.json`, beside `"shared": true`:

```json
"explore": { "id": "habit-grid", "version": 1, "sha256": "…", "powers": ["notifications"], "code": "<fingerprint of app/ at install>" }
```

The origin comes from the catalog, never from the file's own manifest. The
`powers` limit holds while the code that runs (a waiting change's, if any)
is the published code: `code` is a fingerprint of every file under `app/`
(platform `code_fingerprint`), so undoing back to it binds it again. After the
person changes it, it is their own app (a remix), still without full access.

## Links from the website

A "Make your own" button on the site is a link that opens OpenVaffel:

```
openvaffel://explore/<id>?prompt=<words, percent-encoded>
```

- `<id>` is a listing id as above. `prompt` is optional and the only parameter; anything else (another parameter, a second `prompt`, a `#`) and the link is ignored with a message.
- The words are at most 1,000 characters once decoded, valid UTF-8, with no control characters (so one line) and no hidden ones (Unicode format characters such as bidi overrides and zero-width spaces, the line and paragraph separators, variation selectors, U+034F, U+180B–180D, the Hangul fillers and the braille blank; platform `hidden_char`). Runs of spaces become one. The whole link is at most 16 KiB.
- A link never installs anything and never sends anything. If the person has an unchanged copy of the app (installed from this listing, its code still the published code), it opens with the words in its change box. Otherwise OpenVaffel shows the app's sheet (Get, what it asks for, its maker) with the words held; only Get installs it, then it opens with the words. Either way the words wait, marked as from a link, for the person to send.
- The app always comes from the catalog by its id; a link can't name a file or an address.
