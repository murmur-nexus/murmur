# Credential Masking

Every credential value `mur` knows about is replaced by the marker `[redacted]` wherever the runtime
writes or prints text. The tool or upstream that needs a credential still receives the real value;
only what comes back is masked.

Masking is a second line of defence, not a permission. It does not stop a capsule reading or
sending a credential it can reach: [containment](containment.md) and
[capability grants](manifest.md#field-capabilities) are the boundary. Masking keeps a value that a
command echoed, an upstream reflected or a model repeated out of records, logs and terminal output.

---

## Known values { #known-values }

| Value | Where it comes from | Known from |
|---|---|---|
| Every string under `credentials:` in `~/.murmur/config.yaml` | The [`credentials:` section](config.md#credentials), whatever its shape: map values, a lone scalar, list items | The start of every `mur` command, and again at staging |
| A resolved `gateway.api_key` | `credentials.NAME`, the environment variable `NAME`, or a literal in `murmur.yaml` — see [Where `${NAME}` is read from](config.md#credentials-precedence) | Staging, and `mur doctor` once it has read the manifest |
| A rotated key | A new value of `credentials.NAME` read during the session — see [Rotating a key](config.md#credentials-rotation) | The request that reads it. The previous value stays known |
| An OAuth refresh token | `refresh_token` in an [OAuth state file](config.md#oauth-state-file), a new one a token endpoint returned, or the token [`mur auth import`](cli.md#mur-auth-import) reads | Each read of the state file, the refresh or sign in that returned it, and the read of `mur auth import`'s input. A replaced one stays known |
| An OAuth access token | `access_token` in an OAuth state file, or one a refresh or a sign in minted — see [How the gateway uses an entry](config.md#oauth-gateway) | Each read of the state file, and the refresh or sign in that minted it, before it is sent or written |
| An OAuth client secret | The `credentials.NAME` or environment variable `NAME` an `oauth:` entry's `client_secret: ${NAME}` names | The refresh or [`mur auth login`](cli.md#mur-auth-login) that reads it |
| An OAuth authorization code | The `code` a sign-in redirect to `mur auth login` carries | The moment the redirect is read |
| A PKCE verifier | The `code_verifier` `mur auth login` draws for one sign in | The moment it is drawn, before the authorize URL is printed |
| An injected secret | A value a controller sets for a [`control.secrets`](control-surface.md#secrets) name | The moment it is set. It stays known after the controller forgets it |
| A secret-shaped `capabilities.env.allow` value | The host value of an allowed name that looks like a credential and that the credential backstop does not drop, the same names [`W-SEC-024`](diagnostics.md#w-sec-024) warns about | Staging, and `mur doctor` |

## Matching { #matching }

| Rule | Behaviour |
|---|---|
| Marker | `[redacted]`, in place of the whole value |
| Minimum length | `12` bytes. A shorter value is not masked, so a short value that is also an ordinary word leaves prose alone |
| Where in the text | Anywhere its bytes occur, including inside a longer word or a URL |
| Line breaks | A value broken across lines by `\n` or `\r\n` is masked whole: any number of `\n` and `\r` bytes between its characters still match, and the whole span, breaks included, becomes one marker. No other separator is tolerated |
| Overlapping values | The leftmost match wins; of two matches starting at the same byte, the longer |
| Everything else | Byte for byte unchanged. Text holding no known value is written exactly as it was |
| JSON records | Masked inside string values and keys only, through each value's escaped form, with the `\n` and `\r` escapes counted as line breaks. Numbers, `true`, `false`, `null` and structure are never touched, so every line stays valid JSON with its keys in written order |

Masking masked text changes nothing: the marker is shorter than the minimum length.

## What is masked { #what-is-masked }

### In records

Under `~/.murmur/records/<workdir>/<session>/`, laid out in [Session Directories](workdir.md):

| File | Masked |
|---|---|
| `trace.jsonl` | Every line, before it is hashed into the chain, so [`mur trace verify`](cli.md#mur-trace-verify) passes on a masked record |
| `blobs/<sha256>` | Every captured body, prompt and message text, before its digest is taken: the file name, the digest the trace line records and the bytes on disk agree |
| `logs/shell-<ms>.log` and a background command's `logs/<work-id>.log` | The whole log, including output a background command appends as it runs, with a value split across two reads still masked |
| `logs/bootstrap.log`, `logs/hook-<name>.log`, `logs/otel.log`, `logs/check.log` | Every line |
| `out/result.txt`, `out/result_<task>.txt`, `out/compaction-summaries.jsonl` | The whole file |
| `completion.json` | Every string in the document |

The conversation record under `~/.murmur/conversations/` is masked line by line, and again whenever
the runtime rewrites it whole: truncation, and adopting a record written before it had a header.

### In output

| Output | Masked |
|---|---|
| Every line `mur run`, `mur doctor` and every other `mur` command prints, on standard output and standard error | Yes, every error message included, and `mur doctor --json`'s document inside its strings |
| The file `mur run --output` writes | Yes |
| The door's [stream frames](streaming-protocol.md) and JSON-RPC responses | Yes, inside their strings |
| The door token `mur run --json` and `mur token` print | No: that line exists to hand its one reader a credential |

### What the model reads { #what-the-model-reads }

The model reads `[redacted]` in place of a known value in every
[fenced](untrusted-fence.md) block: tool results, untrusted skill results, member answers,
delegation outcomes and untrusted tasks. The tool still receives the real value in its input and
its environment, and a gateway still sends the real key upstream.

## What is not masked { #what-is-not-masked }

| Content | Why it holds a value |
|---|---|
| A trusted task, the system prompt, or `MURMUR.md` holding a value | The model reads it as written. Its copies in records are masked |
| What a hook receives | Tool inputs, the shell command, its standard output and standard error, the inference prompt and output reach a hook as they are. A conversation page a hook reads comes from the masked record |
| A `transport: process` harness's built-in tools, and its own transcripts under `home/` | The harness runs them itself. Calls it makes through the runtime's tools are fenced and masked |
| Files a capsule's code writes | The work folder, `home/`, `tmp/`, and a script capsule's own `out/result.txt`. The copy `mur run --output` writes from it is masked |
| A value shorter than `12` bytes | Below the minimum length |
| A value the runtime does not know | Only the values in [Known values](#known-values) are masked |
| The `state` in the URL `mur auth login` prints | The browser must carry it, so it is printed once; it is single use and ends with the login |
| A transformed value | Base64, hex, reversed, split by anything but line breaks, or split across separate calls, lines or records |
| An all-digit value a JSON record holds as a number | Numbers are never touched |
| Image blobs | Stored as received |
| What is sent upstream | Provider requests, gateway requests and OTLP exports carry what they carry |
| A `network_request` body's digest under `trace.capture: meta` | Taken over the body as it passed; no blob is written |
| A record already on disk | Masking applies when a record is written, so earlier records are not rewritten |
