# process-driver fixture

A test-only process driver, and a fake harness for it to drive, for `tests/process_driver.rs`,
`tests/process_runner.rs` and the process driver runner's own tests. The driver exports
`murmur:driver/process@0.7.0` from the `process-driver` world and imports nothing but WASI.

Drivers built against the retired `@0.1.0` to `@0.6.0` live next door, in
`../process-driver-v1/` to `../process-driver-v6/`, each with the frozen `.wit` it was built from; they exist only to be
refused.

Seven components are committed under `tool/`, all built from `src/process-driver`:

| Component | Cargo feature | Differs in |
| --- | --- | --- |
| `tool/process-driver.wasm` | none (the default) | — |
| `tool/process-driver-signal.wasm` | `signal-int` | `describe().interrupt` is `signal-int` |
| `tool/process-driver-unsupported.wasm` | `unsupported` | `describe().interrupt` is `unsupported`, and the plan names no `interrupt-stdin` |
| `tool/process-driver-no-usage.wasm` | `no-usage` | `describe().reports-usage` is `false`, and `parse` reads no `usage` line |
| `tool/process-driver-no-login-check.wasm` | `no-login-check` | `describe().login-check` is `unavailable("fixture-harness has no way to report its login without a turn")` |
| `tool/process-driver-needs.wasm` | `harness-needs` | `describe().harness-needs` declares `~/fake-harness-sessions` (`read-write`) and the host `example.invalid:443` |
| `tool/process-driver-needs-parent.wasm` | `harness-needs-parent` | `describe().harness-needs` declares `~/fixture-harness-parent/sessions` (`read-write`) |

Every test but the cancel cases and the unreported-usage cases uses the default build.
`fake-harness` is a committed executable bash script; a test copies it and `chmod 755`es its copy.

## The driver

### `describe()`

| Field | Value |
| --- | --- |
| `harness` | `fixture-harness` |
| `binary` | `fixture-cli` |
| `version-args` | `["--version"]` |
| `tested-versions` | `["1.0.0"]` |
| `interrupt` | `stdin-message`, `signal-int` or `unsupported` — the build's, per the table above |
| `required-env` | `["HOME", "FIXTURE_HARNESS_PROFILE"]` |
| `harness-needs` | empty, and the `harness-needs` / `harness-needs-parent` builds' needs per the table above |
| `streams-text` | `true` |
| `reports-usage` | `true`, and `false` in the `no-usage` build |
| `login-check` | `command(["auth", "status"])`, and `unavailable("fixture-harness has no way to report its login without a turn")` in the `no-login-check` build |

### `launch(request)`

`err("empty task")` when `task` is empty, and `err("launch refused by config")` when `config`
contains `refuse-launch`. Otherwise `ok` with:

| Field | Value |
| --- | --- |
| `args` | `["--session", <session.id>, "--mode", "new" or "resume"]`, then `["--model", <model>]` when `model` is set, `["--effort", <effort>]` when `effort` is set and `["--thinking", <thinking>]` when `thinking` is set |
| `env-set` | `[("FIXTURE_FILES", "{files_dir}")]`, then the three bridge variables below when `bridge` is set |
| `files` | one file, `config.json`, holding `config`, or `{}` when `config` is `none` |
| `stdin` | the task's bytes followed by `\n` |
| `keep-stdin-open` | `true` |
| `interrupt-stdin` | `interrupt\n`, and `none` in the `unsupported` build |

When `bridge` is set, `env-set` also carries:

| Variable | Value |
| --- | --- |
| `FIXTURE_BRIDGE_URL` | `bridge.url` |
| `FIXTURE_BRIDGE_TOKEN` | `bridge.bearer-token` |
| `FIXTURE_BRIDGE_TOOLS` | `<server-name>__<tool>` for each bare name in `bridge.tool-names`, comma-joined |

The driver, not the runtime, builds those qualified names, and remembers the `<server-name>__`
prefix so `parse` can strip it off a `tool-call` again. The runtime never spells a harness tool
name in either direction.

### `parse(lines)`

One event per line, read from the first word:

| Line | Event |
| --- | --- |
| `started <id> [<auth>]` | `session-started { id, auth, model: none }`; `auth` defaults to `subscription` |
| `delta <text>` | `text-delta(<text>)` |
| `text <text>` | `text(<text>)` |
| `tdelta <text>` | `thinking-delta(<text>)` |
| `thinking <text>` | `thinking(<text>)` |
| `tool <id> <name> <json>` | `tool-call { id, name with the bridge prefix stripped, input: <json> }` |
| `tstart <id> <name>` | `tool-call-started { id, name with the bridge prefix stripped }` |
| `tprogress <id> <bytes>` | `tool-call-progress { id, input-bytes: <bytes> }` |
| `result <id> ok\|error <output>` | `tool-result { id, output, is-error }` |
| `retry <n> <reason>` | `retry { attempt: <n>, reason }` |
| `usage <member>=<n> ...` | `usage { … }` — see below. Read by every build but `no-usage`, where it is "anything else" |
| `quota <window> [<window> ...]` | `quota([…])` — see below |
| `suggest <text>` | `suggested-prompt(<text>)`; `suggest ` with nothing after the space is an empty suggestion |
| `end <result>` | `turn-end(<result>)` |
| `fail <kind> <message>` | `turn-failed { kind, message }`, `kind` one of `auth`, `quota`, `max-turns`, `canceled`, `harness-error`, `other` |
| anything else | `note(<line>)` |

A word with nothing after it, an unknown failure kind, a `retry` whose attempt is not a number, and
a `tool` / `result` / `tstart` / `tprogress` line with too few fields, and a `tprogress` whose
size is not a number, are all "anything else".

A `usage` line names one or more `<member>=<n>` fields, space-separated, each `<n>` the cumulative
total for the harness run so far. Members it omits are left `none`, so a later line naming only
what changed leaves the rest of the last one standing:

| Field word | `usage` member |
| --- | --- |
| `in` | `input` |
| `out` | `output` |
| `cache-read` | `cache-read` |
| `cache-creation` | `cache-creation` |
| `thinking` | `thinking` |

A field that is not `<member>=<number>`, or an unknown member word, makes the whole line "anything
else".

A `quota` line names one or more windows, space-separated, each
`<name>[,used=<f64>][,resets=<ms>][,minutes=<n>][,state=ok|warning|exhausted]`. The values are
passed through as written, with no range check, so a test can drive the runtime's own validation;
a member that does not parse, an unknown member word or an unknown state makes the whole line
"anything else":

| Field | `quota-window` member |
| --- | --- |
| `<name>` | `name` |
| `used=<f64>` | `used` |
| `resets=<ms>` | `resets-at` |
| `minutes=<n>` | `window-minutes` |
| `state=<word>` | `state` |

### `classify-exit(exit)`

| Exit | Event |
| --- | --- |
| `interrupted` is true | `turn-failed { kind: canceled, message: "interrupted" }` |
| otherwise, `code` is `0` | `turn-end("")` |
| otherwise | `turn-failed { kind: harness-error, message: <stderr-tail> }` |

### `read-login(output)`

| `output.stdout` | `login-state` |
| --- | --- |
| A JSON object with `"loggedIn": true` | `logged-in` |
| A JSON object with `"loggedIn": false` | `logged-out("fixture-harness is not logged in for this user; run fixture-cli auth login")` |
| Anything else | `unknown("fixture-harness printed no loggedIn field")` |

## The fake harness

`fake-harness` answers `auth status` before anything else, with one line and exit `0`:

| Profile | `auth status` prints |
| --- | --- |
| `logged-out` | `{"loggedIn": false, "token": "fixture-secret-0d1e2f"}`. The `token` lets a test prove doctor prints none of the harness's output |
| `login-unreadable` | `not json` |
| any other | `{"loggedIn": true}` |

It answers `--version` with `fixture-harness 1.0.0` (or `fixture-harness 0.9.0` under the
`old-version` profile) and exits. Otherwise it reads one task line from stdin and then follows
`$FIXTURE_HARNESS_PROFILE`. A profile that calls through the bridge needs a capsule with something
to bridge: the `session-status` and `quota` profiles' `session-status` calls need
`capabilities.session_status.read: true`, and a capsule with no tool and no runtime-provided grant gets no bridge at all.

| Profile | What it does |
| --- | --- |
| `happy` | One `text` and one `end`, result `HAPPY-RESULT` |
| `settings` | One `text` and one `end`, result `SETTINGS effort=<e> thinking=<t>`: the `--effort` and `--thinking` values its command line carried, `none` for each it did not |
| `held` | `happy` with the turn held open first for `FIXTURE_HARNESS_HOLD_SECS` seconds (1 by default), or until the path `FIXTURE_HARNESS_RELEASE` names exists when that is set and comes first, result `HELD-RESULT` |
| `usage` | Two cumulative `usage` lines around one `text`, ending at `in=120 out=30` with `cache-read=900 cache-creation=64 thinking=2`, then `end USAGE-RESULT` |
| `usage-zero` | One `usage in=0 out=0`, then `end ZERO-RESULT`: a harness reporting that it spent nothing |
| `usage-turns` | Two turns, reporting `in=40 out=20` and then `in=100 out=50` — totals, not increments |
| `usage-spends` | `usage in=5000 out=5000` on one turn, then `end SPENT` and a 60 s sleep, so a small ceiling is crossed and the harness has to be killed |
| `tool` | One `tool` call, one bridge request, the response as the `result`, the `text` and the `end` |
| `fail-auth`, `fail-quota`, `fail-max-turns`, `fail-canceled`, `fail-harness-error`, `fail-other` | One `fail <kind> the harness says so` |
| `exit-0` | Output with no terminal event, then exit `0` |
| `exit-3` | `boom-on-stderr` on stderr, then exit `3` |
| `silent` | Says nothing and sleeps, so the inactivity window kills it |
| `chatty` | Six lines half a second apart, then `end CHATTY-RESULT` |
| `bridge-call` | `FIXTURE_BRIDGE_CALLS` bridged calls to `FIXTURE_BRIDGE_CALL_TOOL` with `FIXTURE_BRIDGE_CALL_ARGS`, each reported as its own tool result, then the last answer and `end`; with `FIXTURE_BRIDGE_CALL_MARK` set, that file is created in the working folder just before each call is sent |
| `bridge-bench` | `FIXTURE_BRIDGE_CALLS` bridged pings back to back inside one turn, then the last answer and `end` |
| `bridge-parallel` | A bridged `bash` call waiting 8 s in the background, then a bridged echo ping half a second later in the foreground, reported as `c2` before `c1`, then `end PARALLEL-RESULT`. Needs `bash` under `capabilities.shell.allow`. The wait is the bash builtin `read -t 8 <> <(:)`, because the shell tool's sandbox does not let it run `/usr/bin/sleep` |
| `bridge-busy` | Six bridge requests half a second apart with nothing on stdout, then `end BRIDGE-BUSY-RESULT` |
| `long-command` | A `tools/list` kept in `tools-list.answer`; one bridged `bash` call (`c1`) that prints `LONG-START`, waits 8 s, prints 51 000 bytes, prints `LONG-END` and exits 3, its answer in `long-c1.answer`; then `background-command wait` with `wait_secs: 600` until the command is no longer running (`wait-<n>.answer`) and `background-command output` from offset 0 along `next_offset` to `output_bytes` (`page-<n>.answer`); then `end LONG-RESULT`. Needs `bash` under `capabilities.shell.allow` and a bound below 8 s in `MURMUR_BRIDGE_CALL_SECS` |
| `background-job` | One bridged `bash` call (`c1`) that starts two jobs holding its output and exits: one prints `LATE-LINE` and writes `late.txt` 6 s later, the other runs until it is killed, its pid in `forever.pid`. Its answer goes to `bg-c1.answer`; the harness then waits 8 s and ends with `end BG-RESULT` |
| `forever-job` | Writes `harness.pid`; one bridged `bash` call that leaves a job running until it is killed, output redirected, its pid in `forever.pid`; then waits 120 s before `end FOREVER-RESULT`, so a `--deadline` ends the run first |
| `escape-after-return` | One bridged `bash` call (`c1`) that waits 4 s and then runs `cat`, a `$(< …)` read, a write and an exec against `sentinel.txt`, `escaped.txt` and `not-allowed` in `$FIXTURE_PROBE_DIR`, printing each exit status as `cat=`, `read=`, `write=` and `exec=`; then waits for the command and pages its log as `long-command` does, and ends with `end ESCAPE-RESULT`. Needs `FIXTURE_PROBE_DIR` under `capabilities.env.allow` |
| `env` | Notes its environment's variable names and its files directory's mode, then `end ENV-RESULT` |
| `account` | Notes `account USER=<value> LOGNAME=<value>`, each `unset` when the variable is absent, then its environment's variable names, then `end ACCOUNT-RESULT` |
| `old-version` | Reports an untested version to `--version`, then `end OLD-VERSION-RESULT` |
| `turns` | Two turns closed by tool results, then a third opened by `text`, then sleeps |
| `thinking` | `thinking` and `delta` events around one `text`, then `end THINKING-RESULT` |
| `api-key` | `started fixture-session-1 api-key`, then `end API-KEY-RESULT` |
| `memory` | Keeps one conversation per session id and answers with everything it holds. A test running it under a contained class uses the `harness-needs` build and grants `~/fake-harness-sessions` |
| `memory-renames` | `memory`, but a new session is reported back under an id of the harness's own |
| `linger` | `end LINGER`, then ignores stdin closing and sleeps, so the exit grace kills it |
| `interrupt-honours` | Reads stdin until the driver's `interrupt` line arrives, then `fail canceled interrupted by the runtime` and exit `0` |
| `interrupt-ignores` | Never reads stdin and sleeps 600 s, so the interrupt grace runs out and the runtime kills it |
| `interrupt-signal` | Traps `INT`, then `fail canceled interrupted by SIGINT` and exit `0` |
| `member-call` | A formation lead. On a `new` session: one bridged `call-member` to `worker`, the bridge's answer saved to `$HOME/fake-harness-sessions/call-member-answer`, then `end waiting`. On `resume`: reads the prompt up to the first line starting `[call-member] Every call` or `[call-member] Still working`, and ends with the whole prompt on one line |
| `parity` | One `text`, one bridge tool call and its result, then the answer and `end PARITY-ANSWER`. The bridge is called with the arguments the `tool` line reports, `{"msg":"ping"}` |
| `tool-progress` | `parity`, with `tstart c1`, `tprogress c1 12` and `tprogress c1 40` before the `tool` line, whose input is `{"msg":"QXZJ-WKVR-MPLT-YNGH"}` while the bridge is called with the default ping, so the input appears nowhere but the call |
| `tool-progress-large` | `tool-progress`, with 350 `tprogress c1` lines in steps of 20, ending at `7000`, printed back to back |
| `stream` | Three `delta` fragments, the complete `text`, then `end` with the same words |
| `think` | Two `tdelta` fragments, the complete `thinking`, then `text done` and `end DONE` |
| `think-whole` | One complete `thinking` with nothing streaming it, then `text done` and `end DONE` |
| `quota` | `quota five-hour,used=0.25,resets=1792497600000,minutes=300,state=ok seven-day,used=0.1,minutes=10080`, a 1 s pause, a bridged `session-status` call kept in `status-1.answer`; then `quota five-hour,used=0.5,state=warning`, a pause and a second call kept in `status-2.answer`; then `end QUOTA-RESULT` |
| `quota-exhausted` | `quota five-hour,used=1,state=exhausted`, then `text` and `end EXHAUSTED-RESULT` |
| `late-lines` | `usage in=10 out=5`, `text` and `end LATE-RESULT`; then, once stdin closes, a `quota` of two windows, `suggest run the tests next`, a note line, `text LATE-TEXT`, `end LATE-END` and `usage in=9000 out=9000`, and exit `0` inside the exit grace |
| `late-after-grace` | `end GRACE-RESULT`; then, once stdin closes, waits 5 s — past the exit grace — before a `quota` and a `suggest` line it never gets to print |
| `confinement` | Writes its `/proc/self/status` `Seccomp`, `NoNewPrivs` and `NSpid` lines and `readlink /proc/self/ns/net` and `/proc/self/ns/pid` to `confinement.txt`, plus a glob listing of `$FIXTURE_UNGRANTED` when set, and answers with them. Needs `readlink` under `capabilities.shell.allow` |
| `escape` | With no bridge: reads `$FIXTURE_SENTINEL` with `cat`, and opens TCP to `1.1.1.1:80` and `127.0.0.1:$FIXTURE_HOST_PORT` with `/dev/tcp` (five seconds each), writing `read`, `tcp-1.1.1.1` and `tcp-host` outcomes to `escape.txt` and the answer. Needs `cat` under `capabilities.shell.allow` |
| `parent-write` | Writes a file in `$HOME/fixture-harness-parent/sessions/` and one in `$HOME/fixture-harness-parent/`, answering `sessions=OK\|FAIL sibling=OK\|FAIL` |
| `bridge-hold` | One bridged echo ping, its answer in `bridge-answer.txt` and the bridge URL in `bridge-url.txt`, then holds the turn until `go` appears in its working directory (60 s at most) |

`silent`, `turns`, `linger`, `late-after-grace`, `usage-spends` and the three `interrupt-*` profiles write their pid to `harness.pid`
in their working directory, which is how a test proves the harness is dead.

The bridge request is made with bash's own `/dev/tcp` — no `curl` — and the harness's environment
is only what the capsule declared plus the driver's `env-set`. The harness runs under the capsule's
class, which lets it exec bash, its `#!` interpreter, and what `capabilities.shell.allow` grants, so
its pauses are the bash builtin `read -t <seconds> <> <(:)` and its file reads are redirections; a
test running `env`, `account`, `confinement` or `escape` declares `PATH` and allows the programs
those profiles name. A test that bakes a profile into the harness writes one script — the variables,
then this file's body — rather than a wrapper that `exec`s this file, which the class would refuse.

`call_bridge` takes the tool's **bare** name and its arguments as JSON, and prints the response
body on one line. Both arguments default to a `{"msg": "ping-7"}` call against `echo-tool`, which
is what every profile that names neither sends.

| Variable | Read by | Default |
| --- | --- | --- |
| `FIXTURE_BRIDGE_CALL_TOOL` | `bridge-call` | `echo-tool` |
| `FIXTURE_BRIDGE_CALL_ARGS` | `bridge-call` | `{"msg":"ping-7"}` |
| `FIXTURE_BRIDGE_CALLS` | `bridge-call`, `bridge-bench` | `1` for `bridge-call`, `20` for `bridge-bench` |

A capsule whose manifest does not declare these under `capabilities.env.allow` leaves every one of
them on its default.

### The `memory` profiles

The session is on the harness's own command line — `--session <id> --mode new|resume`, which is
where the driver's `launch` puts it — and the conversation is one file per session under
`$HOME/fake-harness-sessions/`. That directory is the *harness's* store, not murmur's map: a test
deletes it to make a resume fail the way a harness that has forgotten a session does.

| Called with | What it does |
| --- | --- |
| `--mode new` | Writes the task line to `$HOME/fake-harness-sessions/<reported id>`, then `started <reported id>` and `end <every task line so far>` |
| `--mode resume`, that file present | Appends the task line, then `started <session id>` and `end <every task line so far>` |
| `--mode resume`, no such file | `fail harness-error no conversation found with session id <session id>`, no `started` line, exit `1` |

`memory` reports the id it was handed. `memory-renames` reports `renamed-<session id>` on a new
session and keys its store on that, which is how a test proves the runtime stores what the harness
said rather than what it asked for; on a resume it reports the id it was handed, like `memory`.

## Rebuild

From the repository root, rebuild all four with:

```bash
scripts/rebuild-components.sh process-driver
scripts/rebuild-components.sh process-driver-signal
scripts/rebuild-components.sh process-driver-unsupported
scripts/rebuild-components.sh process-driver-no-usage
```

`scripts/rebuild-components.sh` with no argument rebuilds them along with every other committed
component. Each name's source, Cargo feature and output are its line in
`crates/capsule-runtime/wit/components.list`.
