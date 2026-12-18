# runtime-rust-sdlc 0.14.1

A Nexus Transit board that takes one unit of work on a Rust command line project from intake to merged code. It spends most of its effort checking that the outcome is real, not designing it. The main check is a stage that runs the program built from main and from the change, and looks for the difference the card asked for.

Design, decisions and gaps: [DESIGN.md](DESIGN.md). The round evidence (test/REPORT.md, the tally and logq fixtures) stays with the board's owner and does not ship in this package.

## The board in one picture

```
Intake ─▶ Plan ─▶ Route ─▶ Build ─▶ Review ─▶ (Host) ─▶ Guard ─▶ Verify ─▶ Ship ─▶ Observe ─▶ Done
 person   capsule  script  capsule  capsule   person    script   capsule   script   script
          criteria  rebase,  code,   reviews   handover  hash,    runs main  push, PR,  fresh main,
          + touch   track,   tests   the diff  command   no test  and the    merge      new cards
          list      hash                                 broken   result     ↘ rescue
            ▲         │               │                    │        │          capsule
            └─────────┘ no clean      └▶ Build or Plan     └▶ Build └▶ Build or Plan
              rebase                                                   (cannot tell: stalls)
                              operator capsule (standing): woken when a card needs a person
```

- **Plan** writes the contract: outcome criteria, each saying what to run or look at and when it passes (an end to end scenario, a measured number against a limit, a visual difference, or a test). It writes no tests and no code. It splits a request that is too big, and stops with a question when a request is unclear or a criterion cannot be observed.
- **Route** (host script, no tokens) is a router. It puts the branch on the current main, creates the children of a split, vendors the dependencies for the capsules, picks the reviewer's track (Plan writes `Track: Review.standard` or `Review.careful`; Route raises it, never lowers it, when Plan's list of files has a Cargo file, more than three files besides documentation or files in two crates, or the contract has a `host` or `perf` criterion), adds `CHANGELOG.md` to that list when Plan left it out, and hashes the contract. Its one refusal: the branch does not rebase, which goes back to Plan (three times at most). Cards that declare the same files are held by Nexus (`touch_lock`).
- **Build** writes the code, and any tests it wants to keep. It may not change the contract.
- **Review** (two tracks, one capsule on two models) reviews the diff: a weakened, ignored or removed test, a contract changed by anyone but Plan, files out of scope, lint. It does not judge whether the criteria hold. It sends the card back to Build or Plan.
- **Host** is a resting place for a card with a criterion that needs a token or the host. It holds the exact command. The person runs it, writes the commands and their output to `.transit/host-result.md` in the card's clone, first line `Commit: <sha of the reviewed commit>`, and moves the card to Guard. Verify judges that output; without it, or when it names another commit, a host criterion cannot pass and the card stalls at Verify.
- **Guard** (host script, no tokens) asks two things no model is asked: are the files Route hashed unchanged, and does a test that passes on main fail with this change, in the situation the card names or in one next to it (see [Variations](#variations))? Either sends the card back to Build (twice at most), and so does a merge conflict. Then it prepares what Verify gets, and writes the pull request body.
- **Verify** (capsule) gets the built result, the card and the criteria, and not the diff, the build record or the review. It writes its own check for each criterion, runs it on main and on the result, and records the output. A new behaviour must differ between the two; a kept one must hold on both. It passes the card, sends it back to Build or Plan, or stalls it because it cannot tell. It can read both source trees, so its blindness to the diff rests partly on its instructions: it has no `git` and no `diff`.
- **Ship** is a branch stage with two tracks. The **script track** (default, no tokens) pushes the branch, opens the pull request from the exact body file, and, when `RSDLC_MERGE=auto`, merges it (squash, with the `Co-authored-by` line Nexus hands every script). Every GitHub call runs in the script capsule `capsules/github/` (no model): see [How the scripts reach GitHub](#how-the-scripts-reach-github). The **rescue track** is a capsule with `murmur/tool-github` (model `claude-haiku-5-5` at effort `low`): the check script moves the card there when the script track fails twice, and a model publishes the branch and the pull request. It cannot merge: `ship.sh check` merges, after CI has passed. If the host cannot merge at all, the pull request waits for a person. While a PR waits, `ship.sh check` keeps it on current trunk, re-proves after each rebase and sees the merge. It rebases when the trunk changed a file the card also changes; on a repository that requires up-to-date branches, where GitHub reports the pull request as `BEHIND`, it also rebases when the trunk moved only in other files.
- **Observe** (host script) checks a fresh clone of the trunk branch: with `full_suite: local` it runs the whole suite there (not the timing proofs: trunk has no diff against itself, so `gate.sh host` skips `perf_`), with `ci` it runs no tests. It proposes cards for what it finds. Nexus gives the merged card's clone back (`release_workspace`). A card that states an expected effect (card fields `effect_claim`, `effect_expected`, `effect_measure`) has it measured here after the merge (`scripts/measure-effect.sh`).
- **The operator** (a standing capsule, `board.sh operator`) is woken when a card needs a person. It reads the board, repairs what it can in a card's clone, and when cards or pull requests conflict it compares what each changed, chooses an order, records why on each card, parks the one that must wait, and tells the person what to merge and which card to re-plan. It can create cards and link them, never merge, push or move a card. It also records `BOARD IMPROVEMENT:` notes when it sees a cause repeat.

## Install

This folder is a preset package: `package.yaml` declares the values that differ per project, and Nexus installs it.

Needs: `nexus` and `mur` on the PATH, a Rust toolchain from rustup (with `rustfmt`, `clippy`, and `llvm-tools` when `coverage` is on), `git`, `jq`, `flock`, `pgrep`, a C compiler, any `cargo` subcommand the project's tests use (such as `cargo-nextest` or `cargo-mutants`) in `$CARGO_HOME/bin`, which is the folder the capsules are granted, the libraries the project's own build links against, and on Linux a systemd user manager with linger on that delegates `cpu io memory pids`. `provision` and `doctor` do not check these. `mur` must be from murmur v0.16.0 or later, and nexus must be 0.2.0 or later. The install checks these two versions first, and with a lower one it writes nothing. For GitHub, the board needs one token in mur's credentials (the install prints the command under "left to do"). It does not need `gh`, or a git login for GitHub in the scripts:

```sh
mur config set -g credentials.GITHUB_TOKEN <fine-grained token for the repository, with the permissions below>
chmod 600 ~/.murmur/config.yaml
```

| Permission | Access | Used for |
|---|---|---|
| Contents | read and write | reading the trunk, pushing and deleting the card's branch, merging |
| Pull requests | read and write | opening, editing, reading, closing and merging pull requests |
| Actions | read and write | CI results and logs, one re-run of a runner failure |
| Commit statuses | read | checks that report through statuses |
| Workflows | read and write | a push that touches `.github/workflows`. `board.sh start` checks it and starts nothing without it |

**A private repository** also needs a read-only git credential on this host (Contents: read), because Nexus itself fetches the trunk for each card with the host's git. `board.sh preflight` checks it. A public repository needs none.

The token is attached by the runtime at `tool-github`'s gateway; no script and no capsule sees it. `GITHUB_TOKEN` is the package credential `github`'s default variable: `--credential github=<VARIABLE>` at install makes a board read another one, so two boards on one machine can use two tokens. One token covers the repositories of one owner.

```sh
nexus transit preset install runtime-rust-sdlc --project /path/to/project   # asks for each value at a terminal
nexus transit preset install runtime-rust-sdlc --project /path/to/project --yes --set github_repo=<owner/name>
bash /path/to/project/.nexus/transit/scripts/board.sh start daemon
```

Or in one command, which clones the project, installs this package, pins the artifacts and starts the daemon with `RUSTUP_HOME` and `CARGO_HOME` (the preset's `start_command` is `board.sh start`; Nexus #258):

```sh
nexus transit target provision local --board <id> --preset runtime-rust-sdlc@0.9.3 --set github_repo=<owner/name> --repo <git url of the project>
```

The target's `presets` folder (in `targets.yaml`) must hold this package. A second `provision` with the same id changes nothing, and (Nexus `0e3ed13`) does not retry a step that failed: run `mur install --frozen` in the capsule folder it names. `mur install` does not read `credentials.GITHUB_TOKEN`, so export `GITHUB_TOKEN` for `provision`, or its release lookups are anonymous and limited to 60 an hour.

`nexus transit preset install` copies the package to `<project>/.nexus/transit/`, fills in every parameter (below), pins each capsule's artifacts (`mur install --frozen`, so the package's `murmur.lock` files must match the manifests: after a pin changes, run `mur install` in each capsule folder of an installed board and copy the locks back), checks the board loads and prints the readiness report `nexus transit doctor` prints. It refuses a missing or wrong value before writing anything. Run it again with `--set <name>=<value>` when your toolchain moves or a setting changes: it keeps the other values, refreshes the files it wrote and keeps any file you changed, writing the fresh copy beside it as `<file>.new`.

Both manifest sets are placed by default: `capsules/set1-process/` and `capsules/set2-http/`. `transport` picks the one that runs, so switching it with `--set transport=<set>` adds and removes no file: on a board that commits `.nexus/transit/`, `git status` shows only modified files. Only the active set's capsules are pinned and checked by `preset install` and `nexus transit doctor`, so the other set's login, key and harness are never needed. `--set install_set1_process=false` or `--set install_set2_http=false` leaves a set out; a `transport` naming a set left out is refused before anything is written, with a line naming the `--set` that places it. Leaving a set out on a reinstall deletes its files that are exactly as the last install wrote them; one you changed stays on disk and is reported. `proving/` is placed only with `proving: true`. The install prints a `not placed` line for each folder it leaves out. A board that commits `.nexus/transit/` holds exactly these files, so `nexus transit preset verify` on a clone of the project reports `matches` with no reinstall.

### Signing in to Claude Code

The `set1-process` capsules and the operator accept either of two things. `set2-http` uses neither.

| What | How |
|---|---|
| A Claude Code login | `claude auth login`, as the user the board runs as |
| A setup token | The variable `CLAUDE_CODE_OAUTH_TOKEN`, holding a token from `claude setup-token` |

**Where the variable must be set.** In the environment of every `nexus transit` command that checks or runs capsules (`preset install`, `doctor`, `tick`, `run`, `daemon`, `target provision`), of `board.sh start` and of `board.sh operator start`. A running daemon keeps the environment it started with, so restart it after you set or change the token.

Two ways of starting do not pass the variable on:

- **A `command` target** gets only the variables in its `env:` and a fixed list. Have the command set the token on the host it reaches. Do not write the token into `targets.yaml`.
- **The `systemd-run` line that nexus prints** needs `-E CLAUDE_CODE_OAUTH_TOKEN` added before its ` -- `.

Do not put the token in a manifest or in the repository. `mur` prints the warning `W-SEC-024` for each of these capsules, whether the variable is set or not: while it is set, the capsule's tools can read it. The commands the capsule runs do not get it.

### Parameters

| Parameter | Type | Default | What it decides |
|---|---|---|---|
| `transport` | `set1-process` or `set2-http`, an installed set | `set1-process` | The manifest set that runs: `capsules/<transport>/<role>/`. `set1-process` uses `murmur/driver-claude-code` (the claude CLI) and needs a Claude Code login or a setup token (see "Signing in to Claude Code"); `set2-http` uses `murmur/driver-anthropic` and needs `ANTHROPIC_API_KEY` in mur's credentials |
| `install_set1_process` | boolean | `true` | Places `capsules/set1-process/`. `false` leaves it out (and removes it on a reinstall); `transport` may not then be `set1-process` |
| `install_set2_http` | boolean | `true` | Places `capsules/set2-http/`, the same way |
| `plan_cpu_percent`, `build_cpu_percent`, `review_cpu_percent`, `ship_cpu_percent` | integer, 100 = one core | 200, 400, 400, 100 | Each capsule's CPU limit. Murmur needs 600 for Build and Review |
| `plan_memory_bytes`, `build_memory_bytes`, `review_memory_bytes`, `ship_memory_bytes` | integer | 2 GiB each | Each capsule's memory limit. Murmur needs 10737418240 for Plan, Build and Review |
| `route_timeout_secs` | integer | 900 | Route's deadline. A cold Murmur build wants 3600 |
| `rustup_home` | path, must hold `toolchains/` | `$RUSTUP_HOME`, else `~/.rustup` | The rustup folder the capsule manifests grant (`interpreter_runtime`) and `board.sh start` exports |
| `cargo_home` | path, made when absent | `$CARGO_HOME`, else `~/.cargo` | The cargo folder, the same way |
| `vendor_dir` | path, made when absent | `~/.cache/rsdlc/vendor` | Where Route vendors a project's locked dependencies for the capsules |
| `verify_dir` | path, made when absent, not under `/tmp` | `~/.cache/rsdlc/verify` | What Guard hands Verify (`bundles/<card>`) and where Verify works (`work/<card>`). Bundles are not removed after a card is done |
| `verify_cpu_percent`, `verify_memory_bytes` | integer | 400, 2 GiB | Verify's limits. Murmur needs 600 and 10737418240 |
| `github_repo` | `owner/name` | the project's `origin` on github.com | The one repository the shipper's `tool-github` may push to and open pull requests on |
| `allow_merge` | boolean | `true` | `true`: the board merges a verified PR (by script, after CI; the rescue capsule never merges). `false`: the board opens it and the owner merges |
| `trunk` | branch name | origin's `HEAD` branch, else `main` | The branch cards start from and merge into (`start_point`) |
| `coverage` | boolean | `false` | The end to end coverage ratchet. It asks for more tests, so it is off unless you want that; ignored with `full_suite: ci` |
| `full_suite` | `local` or `ci` | `local` | Where the whole test suite runs. `ci`: only in the project's CI on the pull request (see "Tests") |
| `signoff` | boolean | `false` | Adds `Signed-off-by` for each commit's author before a push, for a project that requires the DCO |
| `release_note` | boolean | `false` | Adds a `release-note` block to the pull request body: the card title for `feat` and `fix`, else `NONE` |
| `propose_proof_gaps` | boolean | `false` | Observe proposes cards that add missing tests |
| `proving` | boolean | `false` | Places `proving/` (canary cards, fixtures, the manifest drift check) on the board, so `nexus transit prove .nexus/transit` runs there. `nexus transit prove` on the package folder needs no setting |

The four folders (`rustup_home`, `cargo_home`, `vendor_dir`, `verify_dir`) are path parameters, and a path parameter's value belongs to one machine: it never reaches a file the project tracks. See "Machine files" below.

### Machine files

The board's process in `.nexus/transit/` is meant to be committed (its card files and `board/` are not), and every file `preset install` places is the same on every machine except these, which `preset install` writes fully filled in on each machine and keeps out of git by adding them to the repository's `.git/info/exclude` (never to a tracked `.gitignore`):

| File | Why it is per machine |
|---|---|
| `capsules/{set1-process,set2-http}/{planner,builder,reviewer,verifier}/murmur.yaml` (each installed set) | `mur` reads only `murmur.yaml` and needs each `interpreter_runtime` folder as an absolute path |
| `scripts/machine.conf` (copied to `.transit/machine.conf` in each card's clone) | `RSDLC_RUSTUP_HOME`, `RSDLC_CARGO_HOME`, `RSDLC_VENDOR_DIR`, `RSDLC_VERIFY_DIR` |
| `.preset-install.local.json` | This machine's folders, the package folder it installed from, and the hashes of the files above |

`preset.yaml` stays tracked with its `verify_dir` placeholder as written; Transit fills it in from this machine's record each time it reads the preset. The shipper manifests and every `murmur.lock` are tracked.

A second person who clones the project runs the install once, with the same command; it reuses the project's recorded values, resolves the four folders for that machine (`--set`, `$RUSTUP_HOME`/`$CARGO_HOME`, the defaults) and leaves `git status` clean:

```sh
nexus transit preset install runtime-rust-sdlc --project /path/to/clone
```

Until then `nexus transit doctor`, `tick`, the daemon and `add` refuse with "this machine has no value for …", and `nexus transit preset verify` lists the machine files as missing. A board installed before 0.10.1 moves over by installing again: the install prints the `git rm --cached` line for the manifests git already tracks; run it once and commit.

The project needs:

1. A git repo whose `origin` is a github.com repository, with the trunk branch pushed. The install pins the shipper's `tool-github` to that repository (`github_repo`). Clones start from origin's trunk, so anything uncommitted never reaches a capsule. `.transit/` and `target/` belong in `.gitignore`. `.nexus/transit/` is committed, except its card files and the board's state: the lines `.gitignore` needs for it and for `.nexus/transit-run/` are in Nexus's docs, "Set up Transit in a repository" (`docs/content/how-to/set-up-transit-in-a-repository.md`).
2. `AGENTS.md` with the ownership rules: which paths Plan owns and which Build owns.
3. `tests/common/mod.rs` (or the same in a workspace member's `tests/`): a helper that runs the real binary and passes `LLVM_PROFILE_FILE` through to it. Proofs never call a live model or the network. `Cargo.lock` is committed.
4. `tests/golden/` for outputs other tools read (version output, report files).
5. With `full_suite: ci`: GitHub Actions that runs the whole suite on every pull request into the trunk, and, where some test pins output produced far from it, `.config/rsdlc-cross-tests`.

## Model, effort and thinking per stage

`preset.yaml` sets the model, the effort and the thinking on each executor that names a model. A stage that names its model takes neither effort nor thinking from its manifest, and the capsule manifests set neither.

| Stage | Model | Effort | Thinking | Why |
|---|---|---|---|---|
| Plan | `claude-sonnet-5-5` | `high` | `enabled` | It writes the contract and proofs every later stage is judged by |
| Build | `claude-sonnet-5-5` | `medium` | `enabled` | It works inside a contract it cannot edit and a gate it must pass, and Review, Guard and Verify check it |
| Review.standard | `claude-sonnet-5-5` | `high` | `enabled` | A review stage |
| Review.careful | `claude-opus-5-5` | `xhigh` | `enabled` | The track exists to catch what the standard review misses |
| Verify | `claude-sonnet-5-5` | `high` | `enabled` | It judges the outcome without seeing the diff |
| Ship.rescue | `claude-haiku-5-5` | `low` | `enabled` | A mechanical step: push, open a pull request, attach its URL |

Thinking is `enabled` on every row because `murmur/driver-claude-code` does not list these three model ids, so its own default settings decide, and they take `enabled` only. One `preset.yaml` serves both manifest sets, so each value must be one both drivers take.

The pinned drivers, `murmur/driver-claude-code` 0.15.0 (`set1-process`) and `murmur/driver-anthropic` 0.26.0 (`set2-http`), are the first releases that declare these values. They need a `mur` whose `mur version --json` lists `murmur:driver` 0.7.0 or later; a `mur` without it refuses the board's capsules.

To change a value, edit the executor's `effort` or `thinking` in `preset.yaml`. A value the driver does not declare for the model is refused when the stage starts (`E-RUN-070`), and the card stalls.

## Tests

A card should leave the test suite no larger than it needs to be.

**A criterion is not a test.** The contract is a table, `| id | kind | criterion | how to observe | pass when |`, where kind is `new`, `keep` or `host` and "how to observe" starts with `scenario:`, `metric:`, `visual:`, `test:` or `test (guard):`. Verify writes its own check for each and keeps none of them. A unit test is only a guard.

**Earlier tests are not weakened.** Review is asked to find a deleted, ignored or loosened test, and a name removed from `.config/nextest.toml`; the pull request lists every changed line of an existing test. Guard runs, on main and on the change, the tests of every touched module, every touched test file and every test the contract names, and refuses one that passes only on main. A weakened test that still passes is caught by the review, not by a script.

**Test layouts.** A crate with merged test binaries (`autotests = false`, `tests/<binary>/main.rs` with `#[path = "../x.rs"] mod x;`) is supported.

## Variations

When the comparison in the card's own situation is clean, Guard runs the same tests again once per variation, one variable at a time, on main and on the change. `scripts/variations.sh` holds the list, and a repository edits it for its own:

| Variation | The tests run with |
|---|---|
| `home_under_tmp` | `HOME` set to an empty folder under `/tmp` (cargo and rustup keep their own folders) |
| `tree_under_tmp` | the checkout copied under `/tmp` |
| `umask_0002` | `umask 0002` |
| `no_cargo_target_dir` | no `CARGO_TARGET_DIR` and no `--target-dir`: cargo builds into the checkout's `target/` |

A test that passes on main and fails on the change under one of them sends the card back, naming it. A variation main cannot run on this host is reported as not run. Each one costs another run of those tests on both sides, and the `/tmp` checkout compiles the workspace crates again. Verify gets the same file and runs its own checks under each.

**With `full_suite: ci`** no local stage runs the whole suite. The gate lints the changed packages and runs the affected tests, derived from the diff:

1. the unit tests of every touched module,
2. integration test files that name a changed function, type, flag or error code (a name that more than `RSDLC_SURFACE_MAX`, 25, test files mention selects nothing and is reported as left to CI; words in `.transit/surface.txt` always count),
3. test files the card adds or changes,
4. the lines of `.config/rsdlc-cross-tests` whose path pattern matches a changed file. One per line, tab separated: `<path regex> <package> <test target> <module or ->`.

Ship reads the result from the pull request's check runs and commit statuses. A fine-grained token cannot read the check runs of a private repository, and GitHub gives only the first 30, so in those cases, and when the pull request shows no check, the board also reads the Actions runs of the head commit and decides over both. When the commit statuses cannot be read, or the check runs fail for another reason than that missing permission (a rate limit, a server or network error), or the list of Actions runs is incomplete, CI is unknown: the check reports a tool failure with GitHub's reason and nothing is merged. Three things stay invisible: a check run that does not come from GitHub Actions when the token cannot read check runs, one after the first 30, and a commit status after the first 100. A conflicting pull request gets no workflow run. Ship then merges only when every check it can see has passed. A failure the code caused sends the card back to Build with the log in `.transit/ci-failure.log`, three times at most; a failure with no sign of the code in the log is rerun once; anything else stops for a person, with GitHub's reason when a log could not be read. A pull request with no checks stops for a person.

`board.sh start` first runs `scripts/preflight.sh` (alone: `board.sh preflight`): it names, all at once, a missing program, a repository or trunk the token cannot read, each permission the token lacks, and a host whose git cannot read `origin`, and starts nothing until they are fixed. Each gets a `MISSING` line, and the last line, on stderr, holds them all: `preflight: nothing was started. Missing: <first>; <second>`. `nexus transit target provision` puts that line in its answer. It asks through the same capsule and token as the board, and never reads or prints the token. The Contents and Workflows checks each push a one-file commit without a parent to a branch named `rsdlc-preflight-…` and delete the branch at once, also when the run is interrupted; a branch GitHub does not let it delete is named.

### How the scripts reach GitHub

`scripts/github.sh` hands a list of `murmur/tool-github` calls to `mur run` in `capsules/github/`. The component there, `capsule.wasm`, is `murmur/capsule-tool-calls` 0.1.0: it runs the calls in order and stops at the first that fails. It holds no model, so a call costs no tokens.

- The first call installs the pinned tool with `mur install --frozen` in that folder.
- Commits move through a bare repository in a fresh folder under `.nexus/transit-run/github/`, which is removed after the call. The capsule never works in a card's clone.
- A call GitHub or mur refuses stops the script, and the reason is in the card's log or the check's message. A list of reads is tried once more after a network or server failure; a write is not.
- `capsules/github/murmur.yaml` grants the merge when `allow_merge` is true, and closing pull requests, deleting branches, re-running jobs and force pushing. It never grants a push to the default branch.
- CI logs come from GitHub's `productionresultssa0` to `productionresultssa39` storage hosts, which the manifest lists by name. A log on another host is refused with a message naming it: add that host to both `network.allow` lists.

To update `capsule.wasm`, download the release zip of `murmur/capsule-tool-calls` from the murmur-artifacts releases, compare its sha256 with the one the registry lists, and copy the zip's `capsule_tool_calls.wasm` over `capsules/github/capsule.wasm`. In the Nexus repository, the sha256 in test S5 of `tests/transitPresets.rustSdlc.github.test.ts` must change with it. After a new `tool-github` version in `murmur.yaml`, run `mur install` in `capsules/github/` of an installed board and copy its `murmur.lock` back.

## Daily use

```sh
nexus transit add "Title" --field request="what a person should see the program do" --field kind=feature
nexus transit mv <n> Plan          # approving a card is moving it out of Intake
nexus transit needs                # everything waiting on you, why, and the command that unblocks it
nexus transit cost                 # tokens, host script time and wall time per stage, per run, and the last run
nexus transit why <n>              # one card
```

With `allow_merge: true` the board merges the PR itself and the card moves to Observe, then Done, within a couple of minutes. With `allow_merge: false` the owner merges it on GitHub (any method) and the same happens within two minutes. A pull request closed without merging, or one that conflicts with trunk, raises a person after three checks.

## What is tuned for Rust

Everything Rust specific is in these places. A fork for another stack changes only them.

| Where | What is Rust | Change it to |
|---|---|---|
| `scripts/stack.sh` | Every command: `cargo fmt`, `clippy -D warnings`, `cargo test`, `cargo test --test <file> -- --exact <fn>`, `cargo run -- --help`. The protected path patterns. The test binary layout, the affected-test selection and what a code failure looks like in a CI log. The name prefixes (`perf_`, `host_`, `ns_`). The shared `CARGO_TARGET_DIR` for host scripts | Your stack's formatter, linter, test runner, one-proof runner, flag lister and path patterns. Keep each function's contract (it runs in the repo root and returns 0 for yes) |
| `capsules/<set>/*/murmur.yaml` | The toolchain recipe: `workdir_exec`, the linker chain in `shell.allow`, `baseline_env` and `interpreter_runtime` for `~/.rustup` and `~/.cargo`, no network | The grants your toolchain needs. The host folders are the parameters `rustup_home`, `cargo_home` and `vendor_dir`, so a manifest that names one is a machine file (see "Machine files") |
| `capsules/instructions/*.md` | `cargo` examples, the test layout, `tests/regress_*.rs`, `#[ignore]`, the `tests/common` helper | The same rules with your stack's file names |
| `capsules/<set>/shipper/` | Not Rust: GitHub only. Its `repo:` is the parameter `github_repo`. It uses the same token as the scripts. | Another forge: a different tool |
| `capsules/github/`, `scripts/github.sh` | Not Rust: GitHub only. The scripts' calls, see [How the scripts reach GitHub](#how-the-scripts-reach-github) | Another forge: a different tool, and the calls in `lib.sh`, `ship.sh`, `observe.sh` and `preflight.sh` |
| `scripts/board.sh start` | `RUSTUP_TOOLCHAIN`, `RUSTUP_HOME`, `CARGO_HOME` exported before the daemon starts | Your toolchain selectors |

Not Rust, keep as is: `preset.yaml`'s shape, `lib.sh`, `github.sh`, `route.sh`, `verify.sh`, `ship.sh`, `observe.sh`, `gate.sh`, `mutate.sh`, `board.sh`, and the shipper capsule. They call `stack.sh` and know nothing else. `preset.yaml` itself names `capsules/`, `templates/` and `scripts/` and nothing about Rust except the stage intents' mention of `.transit/gate.sh`.

## Settings: `scripts/board.conf` and `scripts/machine.conf`

`scripts/board.conf` holds the settings the host scripts read, each filled in from a parameter at install: `RSDLC_MERGE` (`auto` when `allow_merge` is true, else `owner`), `RSDLC_COVERAGE` (`on` or `off`, from `coverage`), `RSDLC_FULL_SUITE` (`full_suite`), `RSDLC_PROPOSE_GAPS` (`propose_proof_gaps`) and `RSDLC_TRUNK_BRANCH` (`trunk`). It is tracked. Its last lines source `scripts/machine.conf` beside it, which holds this machine's folders: `RSDLC_RUSTUP_HOME`, `RSDLC_CARGO_HOME`, `RSDLC_VENDOR_DIR` and `RSDLC_VERIFY_DIR`. `machine.conf` is a machine file: never committed, written by each machine's install. When it is missing, sourcing `board.conf` prints one line naming `preset install` and fails. Change a value by installing again with `--set`, not by editing either file: an edited file is kept, and later installs write their copy beside it as `<file>.new`.

The proof helper in the project must pass `LLVM_PROFILE_FILE` through to the program it runs, or the coverage ratchet measures nothing.

## Large workspaces

A project with more than 300 locked packages (`RSDLC_SEED_MIN_PACKAGES`) builds with `debug = 0` in clones and host stages (`RSDLC_DEBUGINFO` overrides). At Cargo's default, Murmur's cold test build passed 110 GB. Set the CPU, memory and `route_timeout_secs` parameters above, and give the disk room for a 16 GB build folder per running card.

## Checking the package itself

```sh
nexus transit prove ./runtime-rust-sdlc --set github_repo=<owner/name> --out <folder>   # steered canaries, no model calls; --live adds the planted ones
bash runtime-rust-sdlc/proving/check-manifests.sh                                        # the two manifest sets differ only as recorded
```

## Who the commits and the pull request belong to

Nexus decides (`commit_identity` is absent in `preset.yaml`, so its defaults apply): the author is the project checkout's `user.name` and `user.email`, and every commit carries `Co-authored-by: Nexus by Murmur <332479982+nexus-by-murmur@users.noreply.github.com>`, so GitHub lists that account as a contributor without it being a member of the repository. Scripts get `GIT_AUTHOR_*` and `TRANSIT_CO_AUTHOR` and the squash merge message ends with it. GitHub writes the squash commit's subject: the pull request's title, or with the repository setting "Default message" the commit's own subject when the branch has one commit. Set "Default commit message" to "Pull request title" to always get `<type>(#<card>): <title>`. To change the identity, set `commit_identity` in `preset.yaml`. Pull requests are opened as the owner of the GitHub token. The board does not tell its stages apart by author name: the seal hash keeps Build off the contract.

## When trunk moves under a card

Before the pull request, Guard rebases the card. A plain text conflict goes back to Build with the markers committed and the files named. A conflict in a contract or a sealed test, or a file deleted on one side, stalls the card. On a project with a `CHANGELOG.md` every card declares it, so `touch_lock` lets one card at a time run from Build until it is merged, and such conflicts become rare.

A PR that no longer rebases cleanly raises a person after three checks (`needs` lists it with the command). Run `nexus transit restart <card number> Plan`: Ship's reverse closes the stale PR, Nexus resets the clone to the current trunk and the card plans again. The operator may run it too (`restart` is backward, so its grant allows it).

## Criterion kinds and test names

| Kind | Meaning | Who looks |
|---|---|---|
| `new` | Does not hold on main today; must hold after | Verify, on both: the result must differ from main |
| `keep` | Holds today; must keep holding | Verify, on both |
| `host` | No capsule can observe it: a token, a namespace, a live capsule session, another process's `/proc`, another machine or platform | a person: Review writes the exact command |

Test names still carry what they need: `perf_` is a measured number run alone, `host_` needs a token or the host, `ns_` needs OS isolation (a contained capsule cannot create namespaces, so the host runs them).

## Things that behave differently from what you may expect

- **No live model in a test.** A test that needs a model uses a fixture command in `tests/fixtures/` selected by an environment variable the test sets. `gate.sh` runs with the network closed in capsules. What truly needs the live model is a `host` criterion.
- **Outputs other tools depend on change only on purpose.** Golden files are protected, and `gate.sh` fails a change to one the contract does not name.
- **Existing tests.** A card may add tests. A changed or removed one is the reviewer's to judge, and the pull request lists the lines.
- **Build time.** Host scripts keep one target directory per clone in `~/.cache/rsdlc` (a shared one lets two clones overwrite each other's binary); Observe keeps one per board. Route seeds Murmur's capsule build cache (`mur build-cache`) from its host build and lint of the clone, so Build and Review start warm: a capsule only reuses a dependency built from the same sources at the same path, which Route's build of the same clone gives. On Murmur a cold host build of the capsule test class took 36 to 159 minutes depending on load; the seed is 16 GB, which needs `workdir_max_bytes` above it (40 GiB here; a reflink on btrfs and XFS costs almost no disk).
- **Test classes.** A project with nextest class profiles (`.config/nextest.toml`: `class-capsule`, `class-isolation`, as Murmur has) runs `class-capsule` in capsules and `class-isolation` on the host, in a delegated cgroup scope. Without them, `ns_` proofs are the host-only set.
- **Signed commits.** The branch is pushed unsigned, whatever your git config says: `tool-github` refuses a signed commit, so Ship makes one again without its signature (same tree, author, date and message). On a repository whose rules require signed commits on the branch, GitHub blocks the merge and the card stops for a person, with the number of unverified commits. GitHub signs the squash commit it makes.
- **Merge queues.** When GitHub answers a merge with its merge queue, the board puts the co-author line in the pull request's body and queues it. The queue's own ruleset picks the merge method.
- **C dependencies.** Capsules read `/usr/include` for crates that compile C (Murmur's `ring`).
- **Dependencies.** A capsule has no network, so a project with registry dependencies is built there offline: Route vendors the locked dependencies once per `Cargo.lock` into the vendor folder (`vendor_dir`, default `~/.cache/rsdlc/vendor/`) (`cargo vendor --locked`, 330 MB for Murmur's 376 crates) and points the clone's cargo at them. A card cannot add a crate (no network, and it would change `Cargo.lock`): add dependencies by hand before the card starts.
- **Perf noise.** The test host sat at a load average of 60 to 70 from other people's work for hours, so this was exercised for real. Set generous thresholds with a margin and measure the best of several runs inside the proof.
- **Evidence stays short and stays off main.** Documents live in `.transit/` in each clone (git ignores it). Ship copies the final ones, each under 40 lines, to `.nexus/transit-run/evidence/<n>/` (since 0.8.2 the run data, seals and evidence, lives beside the installed folder, so `nexus transit preset verify` compares only what was installed).

## Cost

`nexus transit cost` prints tokens, capsule time, host script time and wall time per stage across cards, per run and for the last run. Route, Guard and Observe are host scripts and cost no tokens. The Ship capsule is not free: about 6,000 tokens per pull request in the test. It is the price of the GitHub route through `tool-github`; a smaller model suits it.

## Files

```
package.yaml       the package: parameters, version, what is left to do after install
preset.yaml        the board          capsules/          set1-process/ and set2-http/ manifests (both placed; transport picks the one that runs), shared instructions/,
                                                         github/: the scripts' GitHub capsule (murmur.yaml, murmur.lock, capsule.wasm)
templates/         one briefing       scripts/           stack.sh is the Rust file, github.sh the GitHub calls
proving/           canary cards, fixtures, the manifest drift check (placed only with proving: true)
VERSION  DESIGN.md  README.md  CHANGELOG.md  .gitignore
```
