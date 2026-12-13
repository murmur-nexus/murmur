# runtime-rust-sdlc 0.9.11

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
- **Ship** is a branch stage with two tracks. The **script track** (default, no tokens) pushes the branch, opens the pull request from the exact body file, and, when `RSDLC_MERGE=auto`, merges it (squash, with the `Co-authored-by` line Nexus hands every script). The **rescue track** is a capsule with `murmur/tool-github` (model `haiku`): the check script moves the card there when the host's own route to GitHub fails twice, and it pushes and opens through the tool. It cannot merge: `ship.sh check` merges, after CI has passed. If the host cannot merge at all, the pull request waits for a person. While a PR waits, `ship.sh check` keeps it on current trunk, re-proves after each rebase and sees the merge.
- **Observe** (host script) checks a fresh clone of the trunk branch: with `full_suite: local` it runs the whole suite there (not the timing proofs: trunk has no diff against itself, so `gate.sh host` skips `perf_`), with `ci` it runs no tests. It proposes cards for what it finds. Nexus gives the merged card's clone back (`release_workspace`). A card that states an expected effect (card fields `effect_claim`, `effect_expected`, `effect_measure`) has it measured here after the merge (`scripts/measure-effect.sh`).
- **The operator** (a standing capsule, `board.sh operator`) is woken when a card needs a person. It reads the board, repairs what it can in a card's clone, and when cards or pull requests conflict it compares what each changed, chooses an order, records why on each card, parks the one that must wait, and tells the person what to merge and which card to re-plan. It can create cards and link them, never merge, push or move a card. It also records `BOARD IMPROVEMENT:` notes when it sees a cause repeat.

## Install

This folder is a preset package: `package.yaml` declares the values that differ per project, and Nexus installs it.

Needs: `nexus` and `mur` on the PATH, a Rust toolchain from rustup (with `rustfmt`, `clippy`, and `llvm-tools` when `coverage` is on), `git`, `jq`, `flock`, `pgrep`, a C compiler, any `cargo` subcommand the project's tests use (such as `cargo-nextest` or `cargo-mutants`) in `$CARGO_HOME/bin`, which is the folder the capsules are granted, the libraries the project's own build links against, and on Linux a systemd user manager with linger on that delegates `cpu io memory pids`. `provision` and `doctor` do not check these. And for GitHub: `gh` logged in (`gh auth login`) and a token in mur's credentials (the install prints both under "left to do"):

```sh
mur config set -g credentials.GITHUB_TOKEN <fine-grained token: Contents and Pull requests read/write, one repo; also Workflows read/write if a card may change .github/workflows, or GitHub refuses the push>
chmod 600 ~/.murmur/config.yaml
```

The token is attached by the runtime at `tool-github`'s gateway; the shipper capsule never sees it. `GITHUB_TOKEN` is the package credential `github`'s default variable: `--credential github=<VARIABLE>` at install makes a board read another one, so two boards on one machine can use two tokens. One token covers the repositories of one owner.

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

### Parameters

| Parameter | Type | Default | What it decides |
|---|---|---|---|
| `transport` | `set1-process` or `set2-http` | `set1-process` | The manifest set: `capsules/<transport>/<role>/`. `set1-process` uses `murmur/driver-claude-code` (the claude CLI); `set2-http` uses `murmur/driver-anthropic` and needs `ANTHROPIC_API_KEY` in mur's credentials |
| `plan_cpu_percent`, `build_cpu_percent`, `review_cpu_percent`, `ship_cpu_percent` | integer, 100 = one core | 200, 400, 400, 100 | Each capsule's CPU limit. Murmur needs 600 for Build and Review |
| `plan_memory_bytes`, `build_memory_bytes`, `review_memory_bytes`, `ship_memory_bytes` | integer | 2 GiB each | Each capsule's memory limit. Murmur needs 10737418240 for Plan, Build and Review |
| `route_timeout_secs` | integer | 900 | Route's deadline. A cold Murmur build wants 3600 |
| `rustup_home` | path, must hold `toolchains/` | `$RUSTUP_HOME`, else `~/.rustup` | The rustup folder the capsule manifests grant (`interpreter_runtime`) and `board.sh start` exports |
| `cargo_home` | path, must exist | `$CARGO_HOME`, else `~/.cargo` | The cargo folder, the same way |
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

The project needs:

1. A git repo whose `origin` is a github.com repository, with the trunk branch pushed. The install pins the shipper's `tool-github` to that repository (`github_repo`). Clones start from origin's trunk, so anything uncommitted never reaches a capsule. `.nexus/`, `.transit/` and `target/` belong in `.gitignore`.
2. `AGENTS.md` with the ownership rules: which paths Plan owns and which Build owns.
3. `tests/common/mod.rs` (or the same in a workspace member's `tests/`): a helper that runs the real binary and passes `LLVM_PROFILE_FILE` through to it. Proofs never call a live model or the network. `Cargo.lock` is committed.
4. `tests/golden/` for outputs other tools read (version output, report files).
5. With `full_suite: ci`: GitHub Actions that runs the whole suite on every pull request into the trunk, and, where some test pins output produced far from it, `.config/rsdlc-cross-tests`.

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

The token in mur's credentials then also needs **Actions: read and write** (CI results and logs, one re-run of a runner failure) and **Commit statuses: read**. A fine-grained token cannot read check runs at all, so the board reads the Actions runs of the head commit when GitHub refuses or empties the check list. A conflicting pull request gets no workflow run. Ship then merges only when every check on the pull request has passed. A failure the code caused sends the card back to Build with the log in `.transit/ci-failure.log`, three times at most; a failure with no sign of the code in the log is rerun once; anything else stops for a person. A pull request with no checks stops for a person.

`board.sh start` first runs `scripts/preflight.sh` (alone: `board.sh preflight`): it names, all at once, a missing `gh` login, a repository it cannot read, and a token without Actions read, Actions write, Commit statuses read, Pull requests write, Contents write or Workflows write, and starts nothing until they are fixed. It never prints a token. The Contents and Workflows checks each create a branch named `rsdlc-preflight-…` and delete it at once. The check is on the token `gh` uses (`gh auth login`, or `GH_TOKEN` in the daemon's shell).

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
| `capsules/<transport>/*/murmur.yaml` | The toolchain recipe: `workdir_exec`, the linker chain in `shell.allow`, `baseline_env` and `interpreter_runtime` for `~/.rustup` and `~/.cargo`, no network | The grants your toolchain needs. The host folders are the parameters `rustup_home`, `cargo_home` and `vendor_dir` |
| `capsules/instructions/*.md` | `cargo` examples, the test layout, `tests/regress_*.rs`, `#[ignore]`, the `tests/common` helper | The same rules with your stack's file names |
| `capsules/<transport>/shipper/` | Not Rust: GitHub only. Its `repo:` is the parameter `github_repo`. The token needs Contents and Pull requests read/write; `pr_view` also needs Checks and Commit statuses read, which the board does not use | Another forge: a different tool, and `ship.sh`'s and `ship.sh reverse`'s `gh` calls |
| `scripts/board.sh start` | `RUSTUP_TOOLCHAIN`, `RUSTUP_HOME`, `CARGO_HOME` exported before the daemon starts | Your toolchain selectors |

Not Rust, keep as is: `preset.yaml`'s shape, `lib.sh`, `route.sh`, `verify.sh`, `ship.sh`, `observe.sh`, `gate.sh`, `mutate.sh`, `board.sh`, and the shipper capsule. They call `stack.sh` and know nothing else. `preset.yaml` itself names `capsules/`, `templates/` and `scripts/` and nothing about Rust except the stage intents' mention of `.transit/gate.sh`.

## Settings: `scripts/board.conf`

`scripts/board.conf` holds the settings the host scripts read, each filled in from a parameter at install: `RSDLC_MERGE` (`auto` when `allow_merge` is true, else `owner`), `RSDLC_COVERAGE` (`on` or `off`, from `coverage`), `RSDLC_FULL_SUITE` (`full_suite`), `RSDLC_PROPOSE_GAPS` (`propose_proof_gaps`), the toolchain and vendor folders, and `RSDLC_TRUNK_BRANCH` (`trunk`). Change one by installing again with `--set`, not by editing the file: an edited file is kept, and later installs write their copy beside it as `board.conf.new`.

The proof helper in the project must pass `LLVM_PROFILE_FILE` through to the program it runs, or the coverage ratchet measures nothing.

## Large workspaces

A project with more than 300 locked packages (`RSDLC_SEED_MIN_PACKAGES`) builds with `debug = 0` in clones and host stages (`RSDLC_DEBUGINFO` overrides). At Cargo's default, Murmur's cold test build passed 110 GB. Set the CPU, memory and `route_timeout_secs` parameters above, and give the disk room for a 16 GB build folder per running card.

## Checking the package itself

```sh
nexus transit prove ./runtime-rust-sdlc --set github_repo=<owner/name> --out <folder>   # steered canaries, no model calls; --live adds the planted ones
bash runtime-rust-sdlc/proving/check-manifests.sh                                        # the two manifest sets differ only as recorded
```

## Who the commits and the pull request belong to

Nexus decides (`commit_identity` is absent in `preset.yaml`, so its defaults apply): the author is the project checkout's `user.name` and `user.email`, and every commit carries `Co-authored-by: Nexus by Murmur <332479982+nexus-by-murmur@users.noreply.github.com>`, so GitHub lists that account as a contributor without it being a member of the repository. Scripts get `GIT_AUTHOR_*` and `TRANSIT_CO_AUTHOR` and the squash merge message ends with it. A squash merge made by the shipper capsule goes through `murmur/tool-github`, whose `merge_trailer` in `capsules/shipper/murmur.yaml` repeats the same line, because only that entry can add it. To change the identity, set `commit_identity` in `preset.yaml` (and the shipper's `merge_trailer` to match). Pull requests are opened as the owner of the GitHub token. The board does not tell its stages apart by author name: the seal hash keeps Build off the contract.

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
- **Signed commits.** Nexus rewrites the author of every commit, which drops signatures. When your git config signs (`commit.gpgsign = true` with `user.signingkey` and `gpg.format`), Ship signs the branch before it pushes, and a forge rule requiring signed commits accepts it. GitHub shows Verified only for a key on the committer's account.
- **Merge queues.** The board queues the PR (it cannot pick the squash itself) and puts the co-author line in the body first. The repository needs "Allow auto-merge" on.
- **C dependencies.** Capsules read `/usr/include` for crates that compile C (Murmur's `ring`).
- **Dependencies.** A capsule has no network, so a project with registry dependencies is built there offline: Route vendors the locked dependencies once per `Cargo.lock` into the vendor folder (`vendor_dir`, default `~/.cache/rsdlc/vendor/`) (`cargo vendor --locked`, 330 MB for Murmur's 376 crates) and points the clone's cargo at them. A card cannot add a crate (no network, and it would change `Cargo.lock`): add dependencies by hand before the card starts.
- **Perf noise.** The test host sat at a load average of 60 to 70 from other people's work for hours, so this was exercised for real. Set generous thresholds with a margin and measure the best of several runs inside the proof.
- **Evidence stays short and stays off main.** Documents live in `.transit/` in each clone (git ignores it). Ship copies the final ones, each under 40 lines, to `.nexus/transit-run/evidence/<n>/` (since 0.8.2 the run data, seals and evidence, lives beside the installed folder, so `nexus transit preset verify` compares only what was installed).

## Cost

`nexus transit cost` prints tokens, capsule time, host script time and wall time per stage across cards, per run and for the last run. Route, Guard and Observe are host scripts and cost no tokens. The Ship capsule is not free: about 6,000 tokens per pull request in the test. It is the price of the GitHub route through `tool-github`; a smaller model suits it.

## Files

```
package.yaml       the package: parameters, version, what is left to do after install
preset.yaml        the board          capsules/          set1-process/ and set2-http/ manifests, shared instructions/
templates/         one briefing       scripts/           stack.sh is the Rust file
proving/           canary cards, fixtures, the manifest drift check
VERSION  DESIGN.md  README.md  CHANGELOG.md  .gitignore
```
