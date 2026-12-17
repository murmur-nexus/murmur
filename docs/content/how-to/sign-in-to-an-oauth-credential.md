# How to sign in to an OAuth credential

An artifact that calls an OAuth service, such as Google Calendar, needs an access token that
expires within the hour. Murmur keeps one fresh for you: you describe the credential once in
`~/.murmur/config.yaml`, sign in once with `mur auth login`, and every capsule whose gateway names
the credential gets a current access token on each request. The capsule never sees the token, and
neither does the agent.

??? definition "What is a refresh token?"
    A **refresh token** is the long-lived grant an OAuth provider hands out when you sign in. Murmur
    keeps it in `~/.murmur/oauth/NAME.json` and trades it at the provider for short-lived access
    tokens, which are what an upstream service accepts.

    Read more in [`oauth:` section](../reference/config.md#oauth).

The relevant config options are:

| Option | Controls |
|---|---|
| [oauth.NAME.token_url](../reference/config.md#oauth) | Where access tokens are minted |
| [oauth.NAME.authorize_url](../reference/config.md#oauth) | The provider's sign-in page |
| [oauth.NAME.client_id](../reference/config.md#oauth) | The OAuth client you registered with the provider |
| [oauth.NAME.client_secret](../reference/config.md#oauth) | A reference to the client's secret, never the secret |
| [oauth.NAME.scopes](../reference/config.md#oauth) | What the access token may do |
| [oauth.NAME.authorize_params](../reference/config.md#oauth) | Extra parameters the provider's sign-in page needs |
| [gateway.api_key](../reference/manifest.md#gateway-api-key) | Which credential a capsule's artifact is keyed with |

---

## Step 1 — register an OAuth client with the provider

In the provider's developer console, create an OAuth client of the desktop or installed-app type,
and note its client ID and client secret. For Google, that is a client of type **Desktop app** under
**APIs & Services › Credentials**, with the Google Calendar API enabled for its project.

`mur auth login` receives the provider's redirect on `http://127.0.0.1:<port>/callback`. Desktop
clients accept any loopback port; a provider that wants each redirect URI registered needs
`http://127.0.0.1:<port>/callback` with the port you pass to `--port`.

## Step 2 — describe the credential in the config

Pick a name for the credential: upper-case letters, digits and underscores, such as
`GOOGLE_CALENDAR_TOKEN`. It is the `NAME` your capsule's artifact entry uses in
`gateway.api_key: ${NAME}`.

The client secret is kept under `credentials:`, and the entry refers to it by name. Store it first:

```bash
mur config set -g credentials.GOOGLE_CLIENT_SECRET '<client secret>'
```

Then write the whole entry with one `mur auth configure`:

```bash
mur auth configure GOOGLE_CALENDAR_TOKEN \
  --token-url https://oauth2.googleapis.com/token \
  --client-id '<client id>' \
  --client-secret-ref GOOGLE_CLIENT_SECRET \
  --scope https://www.googleapis.com/auth/calendar.readonly \
  --authorize-url https://accounts.google.com/o/oauth2/v2/auth \
  --authorize-param access_type=offline \
  --authorize-param prompt=consent
# Wrote oauth.GOOGLE_CALENDAR_TOKEN to ~/.murmur/config.yaml
```

Google sends a refresh token only when the sign-in page is asked for offline access, and sends it
again on a second sign in only with `prompt=consent`: the two `--authorize-param` flags ask for
both.

The entry in `~/.murmur/config.yaml` now reads:

```yaml
oauth:
  GOOGLE_CALENDAR_TOKEN:
    token_url: https://oauth2.googleapis.com/token
    client_id: <client id>
    client_secret: ${GOOGLE_CLIENT_SECRET}
    scopes:
    - https://www.googleapis.com/auth/calendar.readonly
    authorize_url: https://accounts.google.com/o/oauth2/v2/auth
    authorize_params:
      access_type: offline
      prompt: consent
```

Every value is checked before anything is written, and the entry lands in one write, so a
`mur run` started meanwhile never sees it half done. A value a field cannot hold is refused with
`E-AUTH-007`, naming the field. An entry that already exists is refused with `E-AUTH-008`: add
`--force` to replace it whole. To keep the client ID out of the process list, pipe the entry in as
one JSON object with `--stdin` — see [`mur auth configure`](../reference/cli.md#mur-auth-configure).
To change one field later, use `mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.<field> <value>`.

When an installed artifact declares the sign in, with `supplied_by: gateway` in its
[`auth:` block](../reference/manifest.md#artifact-auth), `mur install` prints one command that
writes the entry from the artifact's declaration and signs in, in place of `mur auth configure`
and Step 3:

```bash
mur auth login GOOGLE_CALENDAR_TOKEN --artifact ana/tool-calendar --client-id '<client id>'
```

It writes `token_url`, `authorize_url`, `scopes`, `authorize_params` and `client_id`, and lists
each on standard error. An entry you already have is used as it is.

The declaration holds no client secret. With a provider that requires one, as Google's desktop
clients do, the first run writes the entry and its sign in ends in
[`E-AUTH-004`](../reference/diagnostics.md#e-auth-004). Add the secret with the two lines above,
then run `mur auth login GOOGLE_CALENDAR_TOKEN`.

## Step 3 — sign in

```bash
mur auth login GOOGLE_CALENDAR_TOKEN
```

`mur` prints the sign-in URL on standard error and opens it in your browser. Sign in, grant the
scopes, and the browser lands on a page saying the sign in for `GOOGLE_CALENDAR_TOKEN` finished.
The terminal prints:

```text
Signed in to GOOGLE_CALENDAR_TOKEN. Scopes granted: https://www.googleapis.com/auth/calendar.readonly
```

The tokens are in `~/.murmur/oauth/GOOGLE_CALENDAR_TOKEN.json`, readable by you alone. `mur` waits
five minutes for the browser; pass `--timeout <seconds>` for longer.

## Step 4 — check the sign in

```bash
mur auth status GOOGLE_CALENDAR_TOKEN
```

```text
GOOGLE_CALENDAR_TOKEN  signed in
  scopes        https://www.googleapis.com/auth/calendar.readonly
  access token  fresh, expires 2026-12-12 10:04 UTC (in 58 min)
  refreshed     2026-12-12 09:04 UTC
```

`mur auth status` with no name lists every `oauth:` entry. No token is ever printed. A program
reads the same state with [`mur auth status --json`](../reference/cli.md#mur-auth-status-json).

## Step 5 — key a capsule with the credential

In the capsule's `manifest.yaml`, name the credential in the calendar tool's gateway, and leave it
out of `control.secrets`:

```yaml
artifacts:
  - name: ana/tool-calendar
    version: "0.1.0"
    runtime: tool
    gateway:
      endpoint: https://www.googleapis.com
      api_key: ${GOOGLE_CALENDAR_TOKEN}
```

`mur run` needs nothing else. Each request carries the stored access token, refreshed shortly
before it expires. If the provider stops accepting the refresh token, the request fails with
`E-RUN-069` and `mur auth status` shows `needs sign in`: run `mur auth login GOOGLE_CALENDAR_TOKEN`
again.

## Step 6 — sign in from another machine

On a server without a browser, pass a fixed port and `--no-browser`:

```bash
mur auth login GOOGLE_CALENDAR_TOKEN --no-browser --port 8765
```

On your own machine, forward that port to the server, then open the URL the server printed:

```bash
ssh -L 8765:127.0.0.1:8765 <server>
```

The provider redirects your browser to `http://127.0.0.1:8765/callback`, which the tunnel carries
to the waiting `mur`.

## Step 7 — import a token another tool already holds

A tool that already signed in, such as one that manages accounts for you, hands its refresh token
to `mur auth import` on standard input. The entry from Step 2 still has to exist, since Murmur
refreshes with its `token_url` and `client_id`:

```bash
printf '%s\n' "$REFRESH_TOKEN" | mur auth import GOOGLE_CALENDAR_TOKEN
```

Run without a pipe, `mur auth import` prompts for the token and reads it with echo off. The access
token is minted on the first request that needs it.

## Step 8 — sign out

```bash
mur auth logout GOOGLE_CALENDAR_TOKEN
```

This deletes `~/.murmur/oauth/GOOGLE_CALENDAR_TOKEN.json` and leaves the config entry. The grant at
the provider stays valid until you revoke it there, for Google at
**myaccount.google.com › Security › Your connections to third-party apps & services**.

## Summary

| Feature / setting | How it works |
|---|---|
| `mur auth configure NAME` | Writes the credential's whole entry in one write, checked before it is written |
| `mur config set -g oauth.NAME.<field>` | Writes one field of the credential's entry, checked as it is set |
| `mur auth login NAME` | Signs in through a browser and stores the refresh and access tokens |
| `mur auth login NAME --artifact <scope>/<name> --client-id <id>` | Writes the entry from an installed artifact's `auth:` block when there is none, then signs in |
| `mur auth status [NAME]` | Shows whether each credential is signed in and when its access token expires |
| `mur auth import NAME` | Stores a refresh token read from standard input |
| `mur auth logout NAME` | Deletes the stored tokens; the provider's grant is not revoked |
| `gateway.api_key: ${NAME}` | Keys an artifact with the credential's access token, refreshed by the runtime |
