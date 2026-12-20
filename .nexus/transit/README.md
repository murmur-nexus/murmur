# runtime-rust-sdlc 0.14.1

A Transit board that takes one change to a Rust command line project from request to merged code. It
spends most of its effort checking that the result is real: it runs the program built from main and
from the change, and looks for the difference the card asked for.

## Stages

| Stage | What happens |
|---|---|
| Intake | A person approves the card by moving it to Plan |
| Plan | A capsule writes what must be true when the change is done |
| Route | A script rebases the branch and picks how carefully to review |
| Build | A capsule writes the code |
| Review | A capsule reviews the diff |
| Host | A person runs the checks no capsule can |
| Guard | A script checks that no working test broke |
| Verify | A capsule checks the result against the plan, without seeing the diff |
| Ship | A script opens the pull request, and merges it if you allow that |
| Observe | A script checks the merged code and proposes follow-up cards |

## What you need

- `mur` from murmur v0.16.0 or later, and nexus 0.2.0 or later
- rustup with `rustfmt` and `clippy`, `git`, `jq` and a C compiler
- A Claude Code login, or an Anthropic API key
- A GitHub token for the project's repository

The project is a GitHub repository with a committed `Cargo.lock`, an `AGENTS.md` and a
`tests/common/` helper that runs the program.

## Install and start

```sh
nexus transit preset install <this folder> --project <project>
bash <project>/.nexus/transit/scripts/board.sh start daemon
```

The install asks for each setting and lists what is left to do, the GitHub token's permissions
included. `board.sh start` names anything missing before it starts.

## More

- Every setting, with its default: `package.yaml`
- Model, effort and thinking per stage: `preset.yaml`
- Everything specific to Rust, to adapt the board to another language: `scripts/stack.sh`
- Design and decisions: `DESIGN.md`
