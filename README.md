![HEADLESS CMS](.github/banner.png)

# opensourceheadlesscms

A headless CMS server written in Rust, with a REST API, GraphQL API, and a React admin UI. Ships with SQLite for quick local use or PostgreSQL + Redis for a full stack.

## Quick start (demo)

```bash
./demo.sh
```

This brings up Postgres + Redis + the CMS backend via Docker Compose, then starts the frontend dev server.

- Admin UI: http://localhost:5173
- API docs: http://localhost:8080/api/docs
- OpenAPI: http://localhost:8080/api/openapi.json
- GraphQL: http://localhost:8080/graphql
- REST v1: http://localhost:8080/api/v1/<type>

### First-run admin login

On first startup against an empty database, the server auto-creates one admin
user and prints the generated credentials to its logs:

```
╔══════════════════════════════════════════════════╗
║            CMS FIRST RUN — ADMIN CREATED         ║
║  Email:    admin@localhost                       ║
║  Password: <randomly generated>                  ║
║  Change this password after first login!         ║
╚══════════════════════════════════════════════════╝
```

`demo.sh` prints this block automatically after the health check passes. If
you missed it, fetch it again with:

```bash
docker compose --profile postgres logs cms-pg | grep -A4 "FIRST RUN"
```

This only happens once — once any user exists in the database, the seed step
is a no-op. If you need to reset it, drop the `pgdata` volume:

```bash
docker compose --profile postgres down -v
```

## Running without Docker

### Backend (SQLite, no external DB)

```bash
cp cms.example.toml cms.toml   # env = "development": a random JWT secret is generated per run
cargo run --bin cms-server
```

### Backend (PostgreSQL)

```bash
docker compose --profile postgres up -d postgres redis
CMS_CONFIG_PATH=cms.postgres.toml cargo run --bin cms-server
```

### Frontend

```bash
cd frontend
npm install
npm run dev
```

## Docker Compose profiles

| Profile    | Command                                       | Stack                          |
|------------|------------------------------------------------|---------------------------------|
| `sqlite`   | `docker compose --profile sqlite up`           | CMS only, embedded SQLite       |
| `postgres` | `docker compose --profile postgres up`         | CMS + PostgreSQL + Redis        |

The `postgres` profile requires `JWT_SECRET` and `POSTGRES_PASSWORD` to be set (copy `.env.example` to `.env`, or export them; `demo.sh` generates throwaway values). `POSTGRES_DB` and `POSTGRES_USER` default to `cms`. Ports bind to `127.0.0.1` unless `CMS_BIND` says otherwise.

### Image with or without the admin UI

The Dockerfile has two targets. The default, `api`, is the API server alone: no admin UI files
are in the image. The `admin` target adds the built admin UI (about 1 MB of static files; Node is
used only while building and is not in the image), served at `http://<host>:8080/admin/`.

```bash
docker build -t cms .                    # API only (default)
docker build --target admin -t cms .     # API + admin UI at /admin/
CMS_IMAGE_TARGET=admin docker compose --profile postgres up --build
```

The session cookie is `Secure` when `env = "production"`, so browsers only keep it over HTTPS
(or on `localhost`). Serve `/admin/` through TLS, or set `[security] cookie_secure = false` only
on a private network.

## Security

Read [SECURITY.md](SECURITY.md) before exposing an instance. In short: set a long random `CMS_JWT_SECRET` (the server refuses to start in `production` without one), keep `env = "production"`, put TLS and login rate-limiting in front of it, and rotate the first-run admin password. Report vulnerabilities privately via GitHub security advisories.

The admin UI authenticates with an `HttpOnly` session cookie (no token in page JavaScript); API clients use `Authorization: Bearer <token>` from `POST /api/auth/login`. Logout (`POST /api/auth/logout`) revokes the session server-side.

### Single sign-on ("Sign in with Kith")

The admin login page can also sign people in through an OpenID Connect provider such as a
[Kith](https://github.com/CarterCole/kith) hub (passkey login, `acr`-based step-up, groups and
roles). Register this server on the provider as a client, then add to `cms.toml`:

```toml
[oidc]
issuer = "https://id.example.com"          # discovery: {issuer}/.well-known/openid-configuration
client_id = "cms"                          # a public client (PKCE) unless you set CMS_OIDC_CLIENT_SECRET
public_url = "https://cms.example.com"     # redirect URI = {public_url}/api/auth/oidc/callback
# min_aal = 2                              # require a second factor (Kith: urn:kith:acr:aal2)
# auto_create = true                       # make an account for a verified email that has none
# default_roles = ["editor"]
# role_map = { "cms-admins" = "admin" }    # provider role/group -> CMS role, applied every sign-in
```

For a Kith hub, `clients.json` needs `{"client_id": "cms", "name": "CMS", "redirect_uris":
["https://cms.example.com/api/auth/oidc/callback"]}` (omit `client_secret` for a public client).
Users are matched by their **verified email**; see [SECURITY.md](SECURITY.md#authentication-model)
for what that trusts. The sign-in ends in the same session cookie as the password login, which
keeps working.

## Redirects

Editors with the `redirects` permission (admins by default) manage redirect rules on the
**Redirects** page. The CMS doesn't serve your site, so your frontend applies them: fetch the whole
list from `GET /api/v1/redirects` at build time or in edge middleware, or look up one path with
`GET /api/v1/redirects/resolve?path=/old-post`, which returns `{"to": "/new-post", "status": 301}`
or 404.

A rule's `from` is an exact path (`/old-post`; a trailing slash doesn't matter) or a prefix ending
in `*` (`/blog/*`). A `*` in `to` receives whatever the wildcard matched, so `/blog/*` →
`/posts/*` sends `/blog/2024/hi` to `/posts/2024/hi`. Exact rules win, then the longest prefix,
and the query string is carried over. Targets must be site paths or http(s) URLs. Regular
expressions aren't supported, so no rule can make matching slow.

## SEO, sitemap and RSS

Give a content type a public URL pattern and it shows up in `/sitemap.xml`. Add `feed: true`
and it gets an RSS 2.0 feed at `/rss/<type>`. Set `fields: true` to add the standard SEO fields
(`meta_title`, `meta_description`, `og_image`, `canonical_url` and `noindex`) to the type:

```yaml
# content-types/article.yaml
seo:
  url: /blog/{year}/{slug}   # placeholders: {slug} {id} {year} {month} {day} or any text field
  fields: true
  feed: true
  # sitemap: true            # default
  # feed_limit: 20
```

Relative patterns are joined to `[site] url` in the server config. Only published items are
listed, with the same field restrictions as the public Content API. Items marked `noindex`, or
whose `canonical_url` points elsewhere, are left out of the sitemap. Both responses are
cacheable for five minutes.

## Media uploads

Editors with permission on the `media` resource can upload images from the editor toolbar, from
an image field, or on the **Media** page. Uploads go to `POST /api/admin/media` (multipart, with a
`file` part and an optional `alt` part) and come back with their URL, pixel size and a `sizes`
map of resized copies, keyed by width, for building a `srcset`:

```json
{ "url": "/media/2026/12/a1b2c3d4-hero.jpg", "width": 2400, "height": 1600,
  "sizes": { "600": "/media/2026/12/a1b2c3d4-hero-w600.jpg", "1000": "…" } }
```

JPEG, PNG, GIF, WebP, AVIF and PDF are accepted, judged by the file's bytes and not its name.
SVG and anything else are refused, because SVG can carry script. Files are served with a
`sandbox` Content-Security-Policy and a year-long immutable cache. If your site runs on another origin than the CMS, set
`[media] public_url` to an absolute URL (such as `https://cms.example.com/media`), so stored image
URLs work there too. Set the limits under
`[media]` in the config.

### S3, R2 and other S3-compatible storage

Set `[media] storage = "s3"` (AWS S3, MinIO, ...) or `"r2"` (Cloudflare R2) to keep uploads in a
bucket instead of on disk. Provide `s3_bucket`, credentials in `CMS_S3_ACCESS_KEY_ID` and
`CMS_S3_SECRET_ACCESS_KEY`, and `public_url`, the address browsers load files from (an
`r2.dev` or custom domain, or a CDN; the bucket must be publicly readable). R2 also needs
`r2_account_id`; other services set `s3_endpoint`. `s3_prefix` puts uploads in a folder of the
bucket. Existing files on local disk are not copied across: move them with your S3 tool and keep
their paths.

## Editor cards and snippets

The rich-text editor's **Card** menu inserts callouts, toggles, buttons, bookmarks, YouTube/Vimeo
embeds and image galleries. Cards are saved as plain HTML with stable classes, so any frontend can
style them without a renderer:

| Card | Saved HTML |
| --- | --- |
| Callout | `<aside data-type="callout" data-emoji="💡" class="cms-callout cms-callout-blue">…blocks…</aside>` (colours: grey, blue, green, yellow, red, purple; show the emoji with `content: attr(data-emoji)`) |
| Toggle | `<details data-type="toggle" class="cms-toggle"><summary class="cms-toggle-heading">…</summary><div data-toggle-content class="cms-toggle-content">…</div></details>` |
| Button | `<p data-type="button" class="cms-button-card"><a class="cms-button" href="…">Text</a></p>` |
| Bookmark | `<figure data-type="bookmark" class="cms-bookmark"><a class="cms-bookmark-link" href="…">` with `.cms-bookmark-title`, `.cms-bookmark-description`, `.cms-bookmark-metadata` (`.cms-bookmark-icon`, `.cms-bookmark-publisher`) and `img.cms-bookmark-thumbnail` |
| Embed | `<figure data-type="embed" data-provider="youtube" class="cms-embed"><iframe src="https://www.youtube-nocookie.com/embed/…"></iframe></figure>` (only `youtube-nocookie.com/embed/` and `player.vimeo.com/video/` sources are accepted) |
| Gallery | `<figure data-type="gallery" class="cms-gallery">` holding `.cms-gallery-row`s of up to three `.cms-gallery-image > img` (at most 9 images) |

The admin's own styles for these are in `frontend/src/index.css` under "Editor cards". Rich text
is stored as written; if you render it on a site, sanitise it there and allow `iframe` only for
the two embed hosts above.

Bookmarks read the page's title, description and image through
`GET /api/admin/link-preview?url=…` (signed-in users who can create or edit content). It refuses
private and loopback addresses unless `security.webhook_allow_private_targets` is on, follows at
most 3 redirects, waits 5 seconds and reads at most 512 KiB of HTML.

**Snippets** are reusable pieces of rich text shared by everyone on the site: select some
content, choose *Snippets → Save selection as snippet*, then insert it anywhere from the same menu.
They use the RBAC resource `snippets` (editors can create, read and update; deleting needs
`delete`, which admins have):

```
GET    /api/admin/snippets          # { snippets, can_create, can_delete }
POST   /api/admin/snippets          # { name, html } → 201; html up to 100 KiB, 500 snippets max
PUT    /api/admin/snippets/{id}     # { name, html }
DELETE /api/admin/snippets/{id}
```

## Globals (site-wide settings)

Globals are named site-wide values that aren't posts: a site title, an announcement list, a
keyword set, a map of nav labels to URLs, a map of theme names to JSON objects. Each one is a
YAML file in `globals/` (`[config_dirs] globals`):

```yaml
name: primary_nav           # lowercase letters, digits, _
slug: primary-nav           # optional; URL-safe, defaults to name with _ → -
label: Primary navigation
kind: map                   # single | list (ordered) | set (unique, stored sorted) | map (ordered label → item)
item: url                   # text (default) | url | json
public: true                # false = only signed-in readers of `globals`
storage: flatfile           # optional override of [globals] storage
max_items: 50               # list/set/map cap (default 500)
default: { Home: /, Blog: /blog }
```

`url` items must be `http(s)://`, `mailto:`, `tel:`, or a site path (`/about`, `#top`).
`json` items can be any JSON value except `null`.

**Reading** (public, CDN-cacheable):

| Endpoint | Returns |
|---|---|
| `GET /api/v1/globals` | `{ "<slug>": value, … }` for every readable global |
| `GET /api/v1/globals?slugs=site-name,primary-nav&names=theme` | the same, for just those (by slug and/or name) |
| `GET /api/v1/globals/<slug>` | `{ slug, name, kind, item, value, updated_at }` |
| `GET /api/v1/globals.js` | ES module: `export const primaryNav = {…};` per global, plus `export default { "primary-nav": … }` |
| `GET /api/v1/globals/<slug>.js` | ES module for that one global (`globals.js?slugs=…` for several) |

The `.js` forms are for build steps. Fetch the module once at build time and import it:

```bash
curl -fsS https://cms.example.com/api/v1/globals.js -o src/generated/globals.js
```

```js
import { primaryNav, siteName } from './generated/globals.js'
```

**GraphQL** has every global as its own typed field under `site`, named by the camelCase
of its slug. A query reads only the globals it names:

```graphql
{ site { siteName primaryNav keywords } }
```

Single `text`/`url` globals are `String`, list/set `text`/`url` are `[String!]`, and maps and
`json` items are `JSON`. Use `globals(slugs: [...], names: [...])` when you also need metadata
(`kind`, `updatedAt`, …), and `global(slug:)` or `global(name:)` for one.

**Editing**: use the admin UI's *Site* section, `PUT /api/admin/globals/<slug>` with `{"value": …}`,
or GraphQL `setGlobal(slug: "primary-nav", value: {...}) { value }` (`name:` works too). Writes need
`update` on the `globals` resource in a role file (`admin`'s `"*"` covers it), for example:

```yaml
permissions:
  globals: { read: true, update: true }
```

**Storage**: each global's value lives in one backend. `[globals] storage` in `cms.toml` sets
the default, and a definition's `storage:` overrides it:

| `storage` | Where |
|---|---|
| `database` (default) | `_cms_globals` table in the SQLite/PostgreSQL database |
| `flatfile` | `<flatfile_dir>/<name>.<json\|yaml\|toml>` (`flatfile_format`). Hand edits and git are fine; files may hold just `value:` |
| `redis` | Key `<redis_key_prefix><name>` in Redis or any Redis-protocol store (`redis_url` or `CMS_GLOBALS_REDIS_URL`) |

## Querying content

`GET /api/v1/<type>` takes Ghost-style query parameters (GraphQL `contentList` takes `filter`
and `order` too):

| Parameter | Example | Meaning |
|---|---|---|
| `filter` | `tags:news+featured:true` | Which items (see below) |
| `order` | `title asc,updated_at desc` | Sort; default `updated_at desc` |
| `fields` | `title,slug,excerpt` | Only these content fields in each item |
| `include` | `authors` | Replace relation ids with the records (users as public profiles) |
| `page`, `per_page` (or `limit`) | `per_page=50` | Paging; at most 100 per page |

`fields` and `include` also work on `GET /api/v1/<type>/<slug>`.

**Filter syntax**

| Expression | Matches |
|---|---|
| `tags:news` | equals; a list field matches if any element equals |
| `title:'Hello, world'` | quote values with spaces or symbols (`\'` for a quote) |
| `status:-draft` | not equal |
| `views:>100`, `>=`, `<`, `<=` | numbers compare as numbers, other values as text (ISO dates sort correctly) |
| `tags:[news,tech]`, `tags:-[news,tech]` | in / not in |
| `title:~rust` | contains, case-insensitive |
| `subtitle:null`, `subtitle:-null` | missing or null / present |
| `a:1+b:2`, `a:1,b:2`, `(a:1,b:2)+c:3` | AND, OR (AND binds tighter), grouping |

Encode `+` as `%2B` in URLs, or use a space, which is read as AND too. Fields can be any of the
type's fields that the caller may read, plus `id`, `status`, `created_at`, `updated_at`,
`created_by` and `updated_by`. Filtering or sorting on a field the caller can't read is a `400`,
so restricted values can't be probed. Anonymous callers still only ever see published items.

## Webhooks

The CMS can POST to a URL whenever content changes, for example to rebuild a static site or purge
a CDN. Add hooks in the admin UI under *Settings → Webhooks* (or `POST /api/admin/webhooks`), or
in `cms.toml`:

```toml
[[webhooks]]
url = "https://api.netlify.com/build_hooks/..."
events = ["*.published", "*.unpublished"]
secret = "a-long-random-string"         # optional; signs requests
content_types = ["article"]             # optional; default all
```

**Events** are `<type>.<event>` with `created`, `updated`, `deleted`, `transitioned`, `published`
(entered the `published` state, including scheduled publishes) and `unpublished` (left it, or was
deleted while published). Patterns: `*`, `article.*`, `*.published`, `article.updated`.

**Payload** (`Content-Type: application/json`, headers `X-CMS-Event`, `X-CMS-Delivery`):

```json
{ "event": "article.published", "content_type": "article", "id": "…",
  "previous_status": "approved", "item": { "id": "…", "status": "published", "fields": { … } },
  "triggered_at": "2026-12-06T01:00:00Z" }
```

`item` holds only the fields the public can see. Requests time out after 10 s and are retried
twice (after 5 s and 30 s) on network errors, `429` and `5xx`; redirects are not followed.

**Verifying**: `X-CMS-Signature: t=<unix seconds>,sha256=<hex>`, where the hex is
HMAC-SHA256 with the hook's secret over `"<t>.<raw body>"`. Admin-made hooks get a generated
`whsec_…` secret, shown once. Reject old `t` values to stop replays.

**Private targets**: hooks made in the admin UI/API can't call loopback, private or link-local
addresses (an SSRF guard; addresses are checked on every delivery and the connection is pinned to
the checked address). Set `[security] webhook_allow_private_targets = true` to allow it, for
example in development. Hooks in `cms.toml` are always allowed. Managing hooks needs the
`webhooks` resource in a role (`admin`'s `"*"` covers it).

## Draft previews

The editor's *Preview* button makes a signed link to the item as it stands, in any workflow
state, valid for 7 days. Anyone holding it can read that one item; nothing else is unlocked.
It shows the fields the public would see once published, and is never cached.

Point the link at your frontend with `preview_url` in the content type YAML (placeholders
`{token}`, `{slug}`, `{id}`, `{type}`); the frontend's preview page then fetches the item:

```yaml
preview_url: https://www.example.com/preview/{token}
```

```js
const item = await fetch(`${CMS}/api/v1/preview/${token}`).then(r => r.json())
```

Without `preview_url`, Preview opens the API URL directly. Links can also be made over GraphQL
(`createPreviewLink(type:, id:, expiresInHours:)`, up to 720 hours) by anyone with `read` and
`update` on the type. Preview tokens are signed with a key derived from `jwt_secret`, so rotating
the secret revokes every link, and a preview token can never be used as a login. A content type
named `preview` would be shadowed by this route.

## Revision history

Every save keeps the previous version of an item. In the admin UI, open an item and click
*History* to see earlier versions, which fields differ from now, and restore one. Over GraphQL:

```graphql
{ contentVersions(type: "article", id: "…") { version status createdBy createdAt fields } }
mutation { restoreContentVersion(type: "article", id: "…", version: 3) { version fields } }
```

Both need `read` and `update` on the type. A restore copies that version's fields into a new
version, so nothing is lost; it never changes the workflow state (restoring an old draft doesn't
unpublish a live item), and fields the caller can't read or write keep their current values.

## API keys

Websites, build steps and scripts authenticate with API keys instead of a user's password.
Make them in the admin UI under *Settings → API keys*, or with `POST /api/admin/api-keys`
from a signed-in session. A key is shown once, when it is made; only its SHA-256 hash is stored.

| Kind | Prefix | What it can do |
|---|---|---|
| `content` | `cms_c_` | Read-only: exactly what an anonymous visitor sees (published content, public globals). Safe to ship in a browser bundle. |
| `admin` | `cms_a_` | Acts as the user who made it, limited to the roles picked for it. Each request uses only the roles its owner **still** holds. For CI and scripts; keep it secret. |

```bash
# make a key (signed-in session; admin keys take "roles": [...], default all of yours)
curl -X POST https://cms.example.com/api/admin/api-keys -H 'content-type: application/json' \
  -b cms_session=... -d '{"name":"Marketing site","kind":"content","expires_in_days":365}'

# use it
curl https://cms.example.com/api/v1/article -H 'Authorization: Bearer cms_c_...'
curl 'https://cms.example.com/api/v1/article?key=cms_c_...'     # content keys only
```

`GET /api/admin/api-keys` lists your keys (never the secret) with when each was last used, and
`DELETE /api/admin/api-keys/<id>` revokes one. Keys can't make or revoke keys. An unknown, revoked
or expired key gets `401` rather than being treated as anonymous, so a misconfigured site fails
loudly. Making keys needs `create` on the `api_keys` resource in a role file (`admin`'s `"*"`
covers it):

```yaml
permissions:
  api_keys: { create: true }
```

Set `[security] require_content_key = true` to make the public read API (`/api/v1/...`) need a
content key or a signed-in caller. Preview links (`/api/v1/preview/<token>`) stay open to whoever holds
the link, and `/sitemap.xml` and `/rss/<type>` stay public, since search engines and feed readers
can't send a key. With the setting on, `/api/v1` responses are sent as `private`, so a shared cache
never hands a keyed response to a caller without a key.

## Configuration

Server config lives in a TOML file (`cms.example.toml` / `cms.postgres.toml`), pointed to via `CMS_CONFIG_PATH`. Content types, workflows, roles and globals are defined under `content-types/`, `workflows/`, `roles/` and `globals/` respectively.

## License

AGPL-3.0-only.
