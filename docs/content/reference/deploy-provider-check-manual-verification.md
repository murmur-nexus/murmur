# Verification — deploy on a VM rented from each cloud provider

!!! warning "Status: **NOT RUN** on every provider. The script is tested against local fakes of each provider's CLI; it has never rented a real VM."

    | Provider | Status |
    |---|---|
    | AWS | **NOT RUN** |
    | Hetzner | **NOT RUN** |
    | DigitalOcean | **NOT RUN** |

    This page is where each provider's run status lives. Paste each run's result line, verbatim,
    into [Recording the result](#recording-the-result), with the date and the host the script ran
    from, then update this table.

`mur` provisions nothing. `mur deploy run --host` deploys a capsule over SSH to a Linux VM you
already run, and `mur destroy` takes it down again; neither creates nor deletes a VM, key,
firewall or IP. So a check of the cloud providers is a check of two things:

1. `mur deploy run` works on a stock Ubuntu 24.04 VM rented from that provider, and the capsule
   it starts stays up and answers a task.
2. Every billed resource the check rented is deleted afterwards.

`scripts/deploy-provider-check.sh` does both in one run. It rents the VM with the provider's own
CLI, runs the real `mur deploy run` and `mur destroy`, deletes everything it created, and lists
the account to show nothing from the run is left.

## The rule for the beta description

| Outcome of a provider's run | What `mur beta list` may say about that provider |
|---|---|
| `result=FAIL`, or not run | Nothing: the provider stays out of the `mur-deploy` description |
| `result=PASS` | It may be named as a place deploy was tested on, never as provisioning |

## Prerequisites

- An account with the provider, and its CLI installed and authenticated through the credential
  variable the script requires. A CLI config file or saved profile alone is refused.

    | Provider | CLI | Credential variable |
    |---|---|---|
    | AWS | `aws` (v2) | `AWS_PROFILE`, or both `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` |
    | Hetzner | `hcloud` | `HCLOUD_TOKEN` |
    | DigitalOcean | `doctl` | `DIGITALOCEAN_ACCESS_TOKEN` (honoured only in doctl's `default` context) |

- `ssh`, `ssh-keygen`, `curl` and `python3` on `PATH`.
- A `mur` with `mur-deploy` compiled in (`--features beta-mur-deploy`) and enabled
  (`mur beta enable mur-deploy`). A dev build cannot download its own release for the VM: pass
  `--mur-binary` with a Linux x86_64 `mur`.
- A project directory holding the manifest from Step 2 of
  [Deploy a capsule to a cloud VM](../how-to/deploy-capsule-cloud.md), with
  `lifecycle: { task_acceptance: queue, after_task: sleep }` so the capsule stays up between tasks,
  and its `.env` holding the model provider key.

## Run it

From the project directory, calling the script by its path in your murmur checkout:

| Provider | Command |
|---|---|
| AWS | `scripts/deploy-provider-check.sh --provider aws --region us-east-1 --confirm` |
| Hetzner | `scripts/deploy-provider-check.sh --provider hetzner --region fsn1 --confirm` |
| DigitalOcean | `scripts/deploy-provider-check.sh --provider digitalocean --region fra1 --confirm` |

Without `--confirm` the script prints what it would create and exits 2. `--help` lists the other
flags: `--mur`, `--mur-binary`, `--env-file`, `--manifest`, `--port` (default `18080`),
`--allow-cidr` (default this machine's public IPv4), `--size`, `--image`, `--ssh-user`,
`--stay-up-secs` (default 60) and `--door-token-env` for a manifest that declares
`network.authentication`.

### What it creates and costs

Each resource is named `murmur-check-<run id>`, and ports 22 and `--port` are open only to
`--allow-cidr`. The run id has the form `mpc-<UTC yyyymmddThhmmss>-<6 hex>`.

| Provider | Resources | Marked with | VM size and image |
|---|---|---|---|
| AWS | key pair, security group in the default VPC, one instance (its volume and network interface go with it) | tag `murmur-check=<run id>` on each | `t3.small`, Canonical Ubuntu 24.04 amd64 AMI |
| Hetzner | SSH key, firewall, one server (its primary IPv4 goes with it) | label `murmur-check=<run id>` on each | `cx23`, `ubuntu-24.04` |
| DigitalOcean | tag `murmur-check:<run id>`, SSH key, one droplet, cloud firewall | the tag on the droplet; the key and firewall by name | `s-1vcpu-1gb`, `ubuntu-24-04-x64` |

A run keeps the VM for a few minutes, so it costs a few cents at the provider's hourly rate for
the smallest VM.

### What it does, in order

1. Refuses, with exit 2 and no provider call, when a credential, the region, a tool, the manifest
   or `mur deploy` is missing.
2. Creates a fresh ed25519 key and a ledger in a scratch directory, and prints the run id.
3. Rents the VM and its key and firewall, writing each to the ledger as the provider confirms it.
4. Waits for the VM to run and for SSH to answer, 300 s each.
5. Runs `mur deploy run --host <ip> --port <port> --json`.
6. Waits `--stay-up-secs`, then checks `GET <url>/.well-known/agent-card.json` answers 200.
7. Sends the task "When I say Ping you say?" and expects `TASK_STATE_COMPLETED`.
8. Runs `mur destroy <deployment id>`.
9. Deletes every ledger entry, the VM first, and prints `deleted <provider> <kind> <id>` for each.
   A resource the provider lists under the run id but never confirmed, because the call failed or
   was interrupted, is deleted too.
10. Lists the account's instances, keys, firewalls or security groups, IPs and volumes, and counts
    what still carries this run's tag or name.

Steps 8 to 10 also run when a step fails, you press Ctrl-C or the terminal closes, including
when the output is piped to a program such as `tee`.

## Reading the result

The last line is the result:

```text
provider=aws region=us-east-1 run=mpc-20261210T091500-3fa2c1 provision=ok deploy=ok stays_up=ok task=ok destroy=ok teardown=ok leaks=0 result=PASS
```

| Field | Values | Meaning |
|---|---|---|
| `provision` | `ok`, `fail` | the VM ran and SSH answered |
| `deploy` | `ok`, `fail`, `skip` | `mur deploy run` exited 0 and printed a deployment id |
| `stays_up` | `ok`, `fail`, `skip` | the agent card answered 200 after `--stay-up-secs` |
| `task` | `ok`, `fail`, `skip` | the task ended `TASK_STATE_COMPLETED` |
| `destroy` | `ok`, `fail`, `skip` | `mur destroy` exited 0 |
| `teardown` | `ok`, `fail` | every ledger entry was deleted and the account could be listed |
| `leaks` | a count | resources from this run the provider still lists |
| `result` | `PASS`, `FAIL` | `PASS` only when every field above is `ok` and `leaks=0` |
| `step` | a step name, or `interrupted` | on `FAIL` only: the first step that failed |

Exit status is 0 for `PASS`, 1 for `FAIL` and 2 for a refusal.

A line `warning: earlier run <id> left <kind> <resource id>` names a resource an earlier run of
the script left behind. It does not fail this run; delete it as below.

### After a FAIL with leaks above 0

The leak check prints each leftover as `left <provider> <kind> <id> <name>`. Delete each one in
the provider's console, or with its CLI, by that id. The scratch directory the script names on a
`FAIL` holds the ledger of everything the run created.

## Recording the result

Add one row per run, and update the status table at the top of this page.

| Provider | Date | Host the script ran from | `mur --version` | Result line, verbatim |
|---|---|---|---|---|
| AWS | | | | NOT RUN |
| Hetzner | | | | NOT RUN |
| DigitalOcean | | | | NOT RUN |
