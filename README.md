# murmur

![Version](https://img.shields.io/github/v/release/murmur-nexus/murmur?style=for-the-badge&color=0000FF)
![GitHub License](https://img.shields.io/github/license/murmur-nexus/murmur?style=for-the-badge&color=00F0D0)


**An infrastructure layer for AI workloads. Package any agent once and run it on any machine. Reproducibly and isolated.**

[English](README.md) · [简体中文](docs/README.zh-CN.md) · [Español](docs/README.es.md)

![murmur: your agent is a file](docs/content/assets/img/murmur-header-agent-is-a-file.png)

[Getting Started](#getting-started) · [How it works](#how-it-works) · [Why Murmur?](#why-murmur) · [Documentation](https://docs.murmur.nexus) · [Website](https://murmur.rs)

<br><p align="center">·</p>

Run an agent in a sandbox, then prove cryptographically what it did.

Murmur packages your agent as a single capsule: inference, tools, skills and configuration, all declared in one manifest. It runs on your own infrastructure and calls out to nothing you did not declare. Because everything is explicit, you can read what the agent does, pin it so every run behaves the same, share it so your team runs an identical environment, and trust that it cannot reach beyond what you granted.

## Getting started

### Install

MacOS (Apple Silicon / Intel) and Linux x86_64
```bash
curl -fsSL https://install.murmur.rs | sh
```

Linux binaries need glibc 2.34 or newer (Debian 12+, Ubuntu 22.04+, RHEL 9+). On older systems, other platforms, or hosts with AppArmor (Ubuntu 23.10+), see [Install mur](https://docs.murmur.nexus/getting-started/install/), or build from source with `cargo install murmur-cli` after the prerequisites in [BUILD.md](BUILD.md).

## How it works

![](https://murmur-static.s3.eu-north-1.amazonaws.com/assets/mur-how-it-works-github.png)

### Create a manifest

Declare a capsule in `murmur.yaml`: its driver, the provider that driver reaches, and how inference runs.
Run `mur install -g murmur/driver-anthropic` first and replace `<VERSION>` with the version it installs.

`murmur.yaml`
```yaml
name: my-capsule
version: "1.0.0"

artifacts:
  - name: murmur/driver-anthropic
    version: "<VERSION>"
    runtime: driver
    gateway:
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}

inference:
  transport: http
  model: claude-sonnet-5-5
  driver:
    artifact: murmur/driver-anthropic
```

### Run the capsule

In the same directory, fetch the declared driver and run the capsule with a task:

```bash
mur config set -g credentials.ANTHROPIC_API_KEY sk-ant-...
mur install
mur run --task "When I say Ping you say?" --output result.txt
```

`--output` writes the agent's answer to `result.txt`, for example:

```bash
> cat result.txt
Pong!
```

Prefer a subscription to an API key? See the [quickstart](https://docs.murmur.nexus/getting-started/quickstart/#want-to-use-a-subscription). Every manifest option is in the [manifest reference](https://docs.murmur.nexus/reference/manifest/).

## Why Murmur?

Agent harnesses shift under you without warning, and every vendor ships opinions you have to work around. Murmur bets the opposite way: one manifest is the whole contract, defined by you. If you own the knowledge domain, you should own the harness too.

- Isolated, WASM-sandboxed capsules, capability-scoped by default
- Reproducible, pinned, versioned artifacts
- Verifiable: every session leaves a sealed record
- Model-agnostic and language-agnostic (anything that compiles to a WASM component)
- OCI-native (deploy to a VM or Kubernetes)

[Read more >](https://murmur.nexus/blog/the-pharmakon-of-a-billion-capsules)

## Contributing

- Sign off your commits (`git commit -s`) per the [DCO 1.1](https://developercertificate.org/).
- Changes to sandbox, capability or network code get extra scrutiny.
- Read [CONTRIBUTING.md](.github/CONTRIBUTING.md) and join us on [Discord](https://discord.gg/Y45yJv5rrC).

## Citation

If you use Murmur in academic work, please cite it. GitHub's "Cite this repository" button reads [CITATION.cff](CITATION.cff); the BibTeX is below. Set `version` to the output of `mur version` for the binary you used:

```bibtex
@software{murmur,
  title  = {Murmur: an infrastructure layer for AI workloads},
  author = {{Murmur Contributors}},
  version = {0.16.0},
  year   = {2026},
  url    = {https://github.com/murmur-nexus/murmur},
  note   = {Apache License 2.0}
}
```

<br>
<p align="center">
  <img src="https://murmur-static.s3.eu-north-1.amazonaws.com/assets/murmur-logo-ascii-animated2.gif" alt="" width="100%">
</p>

## License

Murmur is open source under the `Apache License 2.0`. 