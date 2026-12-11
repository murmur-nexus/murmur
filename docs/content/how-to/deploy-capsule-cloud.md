# How to deploy a capsule to the cloud

!!! warning "Beta feature"

    `mur deploy` and `mur destroy` belong to the beta feature `mur-deploy`. Step 1 enables it.
    Behavior and flags may change in future releases.

`mur deploy run` logs in to a Linux VM you have already created, installs `mur` and your capsule
on it, and starts the capsule as a service that keeps running after you log out. The capsule
answers A2A requests on a port you choose (its *door*), and only from callers that present a token
read on the VM. A capsule that spawns other capsules is the exception: its door takes no token, and
your cloud firewall alone decides who reaches it. You create, firewall and delete the VM through
your cloud provider: `mur deploy` never provisions or terminates a VM.

The relevant manifest options are:

| Option | Controls |
|---|---|
| [lifecycle.task_acceptance](../reference/manifest.md#lifecycle-task-acceptance) | Whether the door takes tasks, one after another under `queue` |
| [lifecycle.after_task](../reference/manifest.md#lifecycle-after-task) | Whether the capsule ends or waits for the next task |
| [network.authentication.scheme](../reference/manifest.md#field-network-authentication) | Whether every caller must present a token |
| [network.authentication.credentials](../reference/manifest.md#field-network-authentication) | Tokens narrower than the operator token, each with its own scopes |
| [inference.driver.artifact](../reference/manifest.md#field-inference) | The driver the capsule reaches its model through |
| [inference.system_prompt_file](../reference/manifest.md#inference-system-prompt) | A local file deploy uploads as the system prompt |
| [deploy.mur_version](../reference/manifest.md#field-deploy) | The `mur` release installed on the VM |
| [capabilities.spawn.allow](../reference/manifest.md#field-capabilities) | The sub-capsules the capsule may delegate to, which deploy installs on the VM with `mur-roost` |

---

## Prerequisites

- An account with a cloud provider, and an SSH key pair whose public key you can add to a new VM
- An Anthropic API key
- `curl` and `jq` on your machine

---

## Step 1 — get `mur deploy`

Install `mur` from the [install script](../getting-started/install.md) or with
`cargo install murmur-cli`. Every release after 0.14.0 includes `mur deploy`. Check that yours
does:

```bash
mur beta list
```

The `mur-deploy` row's second column reads `built in`. Anything else means your `mur` cannot
deploy:

| `mur beta list` shows | Your `mur` | Do this |
|---|---|---|
| `not built` in the `mur-deploy` row | Was built with `--no-default-features` | Rebuild without that flag |
| `This build has no beta features.` | Is a release up to 0.14.0 | Install a newer release |

See [`mur beta`](../reference/cli.md#mur-beta).

Enable the feature:

```bash
mur beta enable mur-deploy
```

```text
Beta feature 'mur-deploy' enabled.
```

The flag is saved in `~/.murmur/config.yaml` and unlocks `mur deploy run`, `mur deploy ls` and
`mur destroy`.

---

## Step 2 — write the manifest

Create a project directory with a `murmur.yaml` file:

```yaml
name: my-agent
version: "0.1.0"

artifacts:
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    gateway:
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}

inference:
  transport: http
  model: {{ v.model_anthropic }}
  driver:
    artifact: murmur/driver-anthropic

lifecycle:
  task_acceptance: queue
  after_task: sleep

network:
  authentication:
    scheme: bearer
    credentials:
      client:
        scopes: [SendMessage, GetTask]
```

The last two blocks are what make the capsule fit to deploy:

| Block | What it does | Without it |
|---|---|---|
| `lifecycle` | `queue` takes task after task; `sleep` keeps the capsule waiting between them | The capsule ends on its own, after one task or when none arrives, and deploy prints [`W-DEPLOY-003`](../reference/diagnostics.md#w-deploy-003) |
| `network.authentication` | The door refuses every caller without a token. The runtime mints an `operator` token holding every scope, and a `client` token that can only start tasks and read the tasks it started | Anyone who reaches the port drives the capsule, and deploy prints [`W-SEC-032`](../reference/diagnostics.md#w-sec-032) |

Hand out the `client` token and leave the `operator` token on the VM. A capsule that declares
`capabilities.spawn.allow` cannot also declare `network.authentication`: the pair is refused with
`E-MAN-003`, and its door answers every caller that reaches the port. See
[The door of a capsule that spawns](#spawn-door).

`mur deploy run` downloads any artifact the manifest declares that this machine does not hold yet.

---

## Step 3 — create a VM

In your cloud provider's console, create a VM:

- **Operating system:** Ubuntu 22.04 LTS or 24.04 LTS, x86_64. The VM must run a systemd system
  manager, as these images do; a VM without one is refused with `E-DEPLOY-008` before anything is
  uploaded.
- **Login:** your SSH public key. Deploy authenticates with a key, from `--ssh-key` or your SSH
  agent, and never prompts for a password.
- **Public IP address:** note it. This page uses `203.0.113.10`.

Deploy logs in as `root`, or as a user with passwordless `sudo`. Which one your VM has depends on
its image:

| Image | Login | Pass |
|---|---|---|
| AWS Ubuntu | `ubuntu`, with passwordless `sudo` | `--ssh-user ubuntu` |
| GCP and Azure Ubuntu | The user named with your SSH key when you created the VM, with passwordless `sudo` | `--ssh-user <that user>` |
| Hetzner and DigitalOcean Ubuntu | `root` | Nothing: `root` is the default |

A login the server refuses fails with `E-DEPLOY-003` beginning `login refused`, quoting the server
and naming the `--ssh-user` to try. A user that is neither `root` nor allowed passwordless `sudo` is
refused with `E-DEPLOY-009`. In both cases nothing is uploaded.

---

## Step 4 — open the ports in the cloud firewall

Choose the port the capsule will answer on. This page uses `8080`, passed to `mur deploy run` as
`--port 8080`.

In your provider's firewall, allow inbound TCP on two ports:

| Port | Used by |
|---|---|
| 22 | `mur deploy run`, `mur destroy` and the `mur token` command of Step 7, over SSH |
| `8080` | Callers of the capsule |

| Provider | Firewall |
|---|---|
| AWS | The instance's security group |
| GCP | A VPC firewall rule targeting the VM |
| Azure | The VM's network security group |
| Hetzner | A cloud firewall applied to the server |
| DigitalOcean | A cloud firewall applied to the droplet |

Allow only the addresses that need each port, such as your own address as `<your IP>/32`. The token
decides who may use the capsule; the firewall decides who may reach it. A capsule that spawns has no
token, so for it the firewall is the only protection: see
[The door of a capsule that spawns](#spawn-door).

Do this before deploying, and always pass `--port`: a port the OS picks is known only once the
capsule starts, too late to open it. The firewall on the VM itself is handled by deploy: it runs
`ufw allow 8080/tcp` there when `ufw` is active, and `mur destroy` removes that rule. The cloud
firewall is outside the VM, where deploy cannot reach.

Deploy checks the result: once the port is open, it fetches the agent card at
`http://<host>:<port>` from your machine, for up to 15 s. When `--host` is an alias in your ssh
config, the URL names the alias's `HostName`, so it works from machines without your config. A port
the cloud firewall does not open to your address fails the deploy with `E-DEPLOY-015`, naming the
port and what the check found; the capsule is stopped and nothing is recorded. Open the port and
deploy again.

When the capsule is served only on a private network, which your machine reaches over SSH through a
jump host but not on the capsule's port, state the check yourself with `--reach-check`. Deploy runs
the command on your machine with `MUR_DEPLOY_URL`, `MUR_DEPLOY_HOST` and `MUR_DEPLOY_PORT` set, and
exit `0` means the capsule is reachable. For example, through a host on that network:

```bash
mur deploy run --host 10.0.4.17 --port 8080 \
  --reach-check 'ssh bastion.internal curl -s -o /dev/null --max-time 5 "$MUR_DEPLOY_URL/.well-known/agent-card.json"'
```

`curl` without `-f` exits `0` on any HTTP answer, a `401` included, so a door that asks for a token
still counts as reachable. Any other exit, or none within 60 s, fails the deploy with
`E-DEPLOY-015`. The command cannot ask for input, so its `ssh` must log in with a key your agent
holds. `mur deploy ls` still asks from your machine, and lists such a deployment as
`unknown (unreachable)`.

---

## Step 5 — deploy

From the project directory:

```bash
mur deploy run \
  --host 203.0.113.10 \
  --port 8080 \
  --ssh-user ubuntu \
  --env ANTHROPIC_API_KEY=sk-ant-...
```

On a VM that logs in as `root`, leave out `--ssh-user`. `--manifest` defaults to `./murmur.yaml`.
If your SSH agent does not hold the VM's key, add `--ssh-key <path>` here, and `-i <path>` to the
`ssh` command in Step 7.

In a terminal, each step is ticked off as it finishes, then the summary box and a `door:` line
appear:

```text
  ✓ ↓ 1 artifact  all cached
  ✓ mur vX.Y.Z  cached
  ✓ ↑ mur binary  221 MB
  ✓ ↑ murmur.yaml
  ✓ ↑ 1 artifact  144 KB
  ✓ ⚙ compile 1 artifact  1 compiled · 0 stored · 0 not wasm · 0 failed  3.5s
  ✓ → capsule  started · port 8080
  ┌────────────────────────────────────────────────────┐
  │  ∞  my-agent                                       │
  │                                                    │
  │  url         http://203.0.113.10:8080              │
  │  port        8080                                  │
  │  deployment  dep_01a25d5c36e47d2090b063db7ba53267  │
  │  time        8s                                    │
  └────────────────────────────────────────────────────┘

door: bearer — read a token on the target: ssh ubuntu@203.0.113.10 sudo -H /usr/local/bin/mur token
```

| Line | Meaning |
|---|---|
| `↓ 1 artifact` | The manifest's driver, `all cached` when this machine already holds it |
| `mur vX.Y.Z` | The `mur` release for the VM, matching yours. The first deploy downloads it, marked `↓`, and shows its size; later deploys use the copy cached in `~/.murmur/bin/`. With `--mur-binary`, the line reads `mur binary  <size>  from --mur-binary` |
| `↑ …` | The `mur` binary, the manifest and the artifacts, uploaded to the VM. A `mur` the VM already has reads `mur binary  unchanged, not uploaded` |
| `⚙ compile` | The VM's `mur` compiling the artifacts, so the capsule's first launch does not |
| `→ capsule` | The capsule started, answered on its port on the VM, and passed the check of its URL from your machine, or `--reach-check` |
| `door:` | The command that reads a token on the VM; Step 7 uses it |

Save the deployment ID: `mur destroy` takes it.

The output is split across two streams:

| Stream | Carries |
|---|---|
| stderr | The progress steps, drawn only when stderr is a terminal; any warning |
| stdout | The box when stdout is a terminal, three plain lines when it is not, then the `door:` line |

Piped, as in `mur deploy run … | cat` or in CI, stdout is:

```text
url:        http://203.0.113.10:8080
port:       8080
deployment: dep_01a25d5bfd347752b501143abf72c6e2
door: bearer — read a token on the target: ssh ubuntu@203.0.113.10 sudo -H /usr/local/bin/mur token
```

For scripts, `--json` prints one JSON object instead; see
[`mur deploy run` output](../reference/cli.md#mur-deploy-run-output).

The deploy above prints no warning. A `W-DEPLOY-003` or `W-SEC-032` line on stderr means the
manifest lacks Step 2's `lifecycle` or `network` block. A capsule that spawns always prints
`W-SEC-032`: see [The door of a capsule that spawns](#spawn-door).

One host holds one deployment. A second `mur deploy run` to that VM is refused with
`E-DEPLOY-012`, before anything on it changes, until you
[destroy the first](#step-9-tear-the-deployment-down), or pass `--replace` to deploy in its place.
With `--replace`, the first deployment keeps running until the uploads are done, is stopped only
then, and is torn down once the new one is up and recorded; when the new one fails, the first is
started again as it was. The VM itself says which deployments it holds, so the refusal holds
whatever `--host` names it (its IP address, a DNS name or an SSH config alias), from whatever
machine the first deploy came, and also for a stopped capsule or a deploy that did not finish.

The first deploy to a VM pins its SSH host key in `~/.murmur/known_hosts` and prints one line
saying so. A VM deleted and created again at the same address has a new key, so the next
`mur deploy run --replace` or `mur destroy` to it stops with `E-DEPLOY-016` before logging in. To
accept the new key:

1. On the new VM, from your provider's console, run the `ssh-keygen -lf` command the error gives,
   for example `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`.
2. When it prints the `presented:` fingerprint of the error, run the command the error gives, which
   adds `--accept-host-key SHA256:<fingerprint>`.

See [The host's SSH key](../reference/cli.md#deploy-host-key).

### What `mur deploy run` does

1. Checks the manifest, its artifacts and files, every `--env` entry, and each model's limits as
   `mur run` would, all on this machine before connecting
2. Checks the VM's SSH host key against the one pinned for it, logs in, and checks that the login
   is `root` or has passwordless `sudo`, that the VM runs systemd, and that it holds no deployment
   (with `--replace`, notes the one to take over)
3. Uploads `mur`, the manifest, the files it names and the artifacts to a temporary directory in the
   login's home, then (with `--replace`, after stopping the deployment it takes over) installs
   them as root: `mur` at `/usr/local/bin/mur`, the capsule's files and its `.env` (mode `600`) in
   `/root/mur-<id>/`, the artifacts in `/root/.murmur/artifacts/`.
   `mur` is uploaded and installed only when `/usr/local/bin/mur` on the VM is not already the same
   file: a regular, root-owned file of mode `755` with the same SHA-256. A deploy that keeps it
   says `mur binary  unchanged, not uploaded` on a terminal, and prints one line on stderr when
   stderr is not a terminal or under `--json`
4. Compiles the artifacts with the VM's `mur`
5. Starts the capsule as the systemd service `mur-<deployment ID>.service`, and waits until it
   answers on its port
6. Opens the port: a port forward from the VM's public address, and `ufw allow <port>/tcp` when
   `ufw` is active
7. Checks that the capsule answers at its URL from your machine, or runs `--reach-check`; when the
   check fails, the deploy fails with `E-DEPLOY-015` and removes what it put on the VM
8. Records the deployment in `~/.murmur/deployments.json`; with `--replace`, then tears down the
   deployment it took over, keeping the port forward and `ufw` rule of a port the new one uses

`<id>` is the last six hex characters of the deployment ID. The service belongs to no login, so the
capsule keeps running after every SSH connection ends; `systemctl status mur-<deployment ID>.service`
on the VM shows it. The service runs until `mur destroy` removes it:

| The capsule | What systemd does |
|---|---|
| Crashes, is killed with `kill -9`, or exits non-zero | Starts it again 2 s later, at most 5 times in 5 minutes |
| Is stopped with `kill` or `mur stop` on the VM while a task runs | The same: the cancelled task makes it exit non-zero |
| The VM reboots | Starts it at boot, on the same port, with the port forward applied again |
| Ends on its own (its `lifecycle`), or is stopped with `kill` or `mur stop` on the VM while idle | Leaves it ended, at boot too |

The `door:` line's token stays the same across every restart and reboot. The complete flow, the
restart rules, its bounds and its error codes are in
[`mur deploy run`](../reference/cli.md#mur-deploy-run), and every flag is listed there.

---

## Step 6 — check the agent card

The agent card is the one thing the door serves without a token:

```bash
curl -s http://203.0.113.10:8080/.well-known/agent-card.json | jq '{name, securitySchemes, securityRequirements}'
```

```json
{
  "name": "my-agent",
  "securitySchemes": {
    "bearer": {
      "httpAuthSecurityScheme": {
        "description": "A token this capsule's runtime mints at launch and accepts until the session ends.",
        "scheme": "Bearer"
      }
    }
  },
  "securityRequirements": [
    {
      "schemes": {
        "bearer": {
          "list": []
        }
      }
    }
  ]
}
```

`securitySchemes` tells every caller that the door takes a bearer token. Leave off the `jq` filter
to see the whole card. What the public card leaves out, and what a token holder reads on the
extended card, is in [Agent Card: Security](../reference/agent-card.md#security).

---

## Step 7 — send a task

Read a token by running, from your machine, the command the `door:` line printed, with
`--credential client` added:

```bash
TOKEN=$(ssh ubuntu@203.0.113.10 sudo -H /usr/local/bin/mur token --credential client)
```

[`mur token`](../reference/cli.md#mur-token) prints exactly one token. Without `--credential` it
prints the `operator` token. On a VM that logs in as `root`, the `door:` line's command has no
`sudo -H`. Every deploy mints new tokens; a restart or a reboot of the capsule keeps them.

Send a message with the token:

```bash
curl -s -X POST http://203.0.113.10:8080 \
  -H "Content-Type: application/json" \
  -H "A2A-Version: 1.0" \
  -H "Authorization: Bearer $TOKEN" \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "SendMessage",
    "params": {
      "message": {
        "messageId": "msg-001",
        "role": "ROLE_USER",
        "parts": [{"text": "Hello from the cloud."}]
      }
    }
  }' | jq .
```

The door answers once the task has finished, with the model's answer in the `response` artifact:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "task": {
      "artifacts": [
        {
          "artifactId": "response",
          "name": "response",
          "parts": [
            {
              "mediaType": "text/plain",
              "text": "done"
            }
          ]
        }
      ],
      "contextId": "ctx_01a25d5c5c97757181f6a3c31b738dc5",
      "id": "tsk_01a25d5c5c97757181f6a3b0c18e91b6",
      "status": {
        "message": {
          "contextId": "ctx_01a25d5c5c97757181f6a3c31b738dc5",
          "messageId": "msg_tsk_01a25d5c5c97757181f6a3b0c18e91b6_status",
          "parts": [
            {
              "mediaType": "text/plain",
              "text": "task completed"
            }
          ],
          "role": "ROLE_AGENT",
          "taskId": "tsk_01a25d5c5c97757181f6a3b0c18e91b6"
        },
        "state": "TASK_STATE_COMPLETED",
        "timestamp": "2026-12-10T00:31:03.848Z"
      }
    }
  }
}
```

The same request without the `Authorization` header is refused, here run with `curl -s -i` to show
the status line:

```text
HTTP/1.1 401 Unauthorized
content-type: application/json
www-authenticate: Bearer realm="my-agent"
content-length: 127
connection: close

{"error":"unauthenticated","message":"this door takes a token this capsule's runtime minted, as Authorization: Bearer <token>"}
```

To be answered as soon as the task is accepted, add `"configuration": {"returnImmediately": true}`
to `params`, then poll `GetTask`, which the `client` token may call for the tasks it started — see
[Agent Card: Answers](../reference/agent-card.md#send-message-response). The full message protocol
is in [Connect two capsules with A2A messaging](./capsules-a2a-messaging.md).

---

## Step 8 — list deployments

```bash
mur deploy ls
```

```text
DEPLOYMENT_ID                           PROVIDER      REGION        STATUS                 URL
---------------------------------------------------------------------------------------------------------------
dep_01a25d5c36e47d2090b063db7ba53267    manual                      running                http://203.0.113.10:8080
```

`mur deploy ls` asks each capsule's door for its agent card, from your machine, and waits at most
3 seconds. For a door that does not answer, it then asks the VM over SSH, with the deployment's
own login and key and as root, whether the capsule ended on purpose, waiting at most 10 seconds
and writing nothing:

| `STATUS` | Meaning |
|---|---|
| `running` | The door answered, with any status: a `401` counts |
| `ended` | The door does not answer, and the VM says the capsule ended on purpose: it exited `0` without being asked to stop, as `lifecycle.after_task: exit` does |
| `not answering` | The VM refused the connection, or accepted it and sent no answer, and did not report an end: the capsule crashed, was stopped, keeps failing, or the VM could not be asked |
| `unknown (unreachable)` | No connection at all: the VM is down, or a firewall drops your address |

`mur deploy ls --no-check` contacts nothing and shows the status recorded at deploy time:

```text
DEPLOYMENT_ID                           PROVIDER      REGION        STATUS                 URL
---------------------------------------------------------------------------------------------------------------
dep_01a25d5c36e47d2090b063db7ba53267    manual                      running (last known)   http://203.0.113.10:8080
```

---

## Step 9 — tear the deployment down

```bash
mur destroy dep_01a25d5c36e47d2090b063db7ba53267
```

```text
stopped mur-dep_01a25d5c36e47d2090b063db7ba53267.service on 203.0.113.10
copied the records of 1 session to /home/me/.murmur/records/deployments/dep_01a25d5c36e47d2090b063db7ba53267
removed 1 port forwarding rule for port 8080
removed the ufw rule allowing 8080/tcp
removed /root/mur-a53267 and /root/mur-a53267-state on 203.0.113.10 (the deployment's files, .env and door key)
removed /root/.murmur/records/root/mur-a53267 on 203.0.113.10 (the deployment's session records)
removed /usr/local/bin/mur on 203.0.113.10
removed /root/.murmur on 203.0.113.10 (installed artifacts, compiled forms, the record-seal key)
set net.ipv4.conf.all.route_localnet back to 0 on 203.0.113.10
removed /root/.murmur-deploy on 203.0.113.10 (deploy's notes on what it created)
removed record dep_01a25d5c36e47d2090b063db7ba53267
```

A unique prefix of the ID is enough. `mur destroy` logs in as the deployment's `--ssh-user` and, as
root:

1. Stops the capsule's service, which ends every capsule process, and removes its unit file, so
   nothing starts it at the next boot
2. Copies the capsule's session records to `~/.murmur/records/deployments/<deployment ID>/` on your
   machine, with the VM's record-seal public key; `--discard-records` skips the copy
3. Deletes the port forwarding rule for the port
4. Runs `ufw delete allow <port>/tcp`, when deploy added that rule
5. Removes `/root/mur-<id>/`, which holds the capsule's files and its `.env`, the state directory
   `/root/mur-<id>-state/`, which holds its door key, and the capsule's session records
6. When no other deployment is on the VM, removes what deploy installed there: `/usr/local/bin/mur`,
   `/root/.murmur/`, and the `net.ipv4.conf.all.route_localnet` setting, set back to its earlier
   value

It then removes the record from `~/.murmur/deployments.json`. The copied records stay readable after
the VM is gone:

```bash
mur trace show <session ID>
mur trace verify <session ID> --public-key ~/.murmur/records/deployments/<deployment ID>/record-seal.pub
```

When a step fails, the records cannot be copied, or the VM cannot be reached, `mur destroy` fails with
`E-DEPLOY-013`, says which step and why, and keeps the record; records that were not copied stay on
the VM. Run it again once the cause is fixed, or add `--forget` to
remove the record anyway. See [`mur destroy`](../reference/cli.md#mur-destroy).

The VM keeps running, and the cloud firewall rules of Step 4 stay: delete both in your provider's
console.

---

## Reference: using a system prompt file

To read the system prompt from a file, set `inference.system_prompt_file`:

```yaml
inference:
  transport: http
  model: {{ v.model_anthropic }}
  system_prompt_file: instructions.md
  driver:
    artifact: murmur/driver-anthropic
```

`mur deploy run` checks that `instructions.md` exists before it connects, and uploads it beside the
manifest. A relative path resolves against the manifest's directory.

---

## Reference: passing environment variables

Pass each secret the manifest reads with `--env KEY=VALUE`, once per variable:

```bash
mur deploy run \
  --host 203.0.113.10 \
  --port 8080 \
  --ssh-user ubuntu \
  --env ANTHROPIC_API_KEY=sk-ant-... \
  --env DATABASE_URL=postgres://user:pass@host/db
```

Or name a file of `KEY=VALUE` lines with `--env-file`:

```bash
mur deploy run --host 203.0.113.10 --port 8080 --ssh-user ubuntu --env-file ./secrets.env
```

| Given | Variables used |
|---|---|
| One or more `--env` | Those entries only; `--env-file` and `.env` are not read |
| `--env-file`, no `--env` | That file's lines; `export KEY=VALUE` lines and `#` comments are accepted |
| Neither | The `.env` file beside the manifest, when there is one |

Deploy checks every `--env` entry before it connects: an entry with no `=` or an empty key fails
with `E-DEPLOY-001`. On the VM the variables are stored in `/root/mur-<id>/.env`, mode `600`, and
the capsule's service reads them from there. In the manifest, write each one as `${NAME}`, as Step 2
does with `${ANTHROPIC_API_KEY}`.

---

## Reference: using a pre-built binary

Deploy installs the `mur` release whose version matches the `mur` you run, downloaded from GitHub
once and cached in `~/.murmur/bin/mur-<version>-linux-x86_64`. A development build, whose version
ends in `-dev`, has no release, and deploy refuses it with `E-DEPLOY-006`:

```text
error[E-DEPLOY-006]: mur 0.15.0-dev is a development build, and has no release to download for linux-x86_64
  hint: pass --mur-binary <path to a mur built for linux-x86_64>, or set deploy.mur_version in murmur.yaml to a released version
```

Pass a Linux x86_64 `mur` you built yourself with `--mur-binary`:

```bash
mur deploy run \
  --host 203.0.113.10 \
  --port 8080 \
  --ssh-user ubuntu \
  --env ANTHROPIC_API_KEY=sk-ant-... \
  --mur-binary ./target/x86_64-unknown-linux-musl/release/mur
```

To build a static binary, which runs on any Linux distribution:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl -p murmur-cli
```

The other causes of `E-DEPLOY-006`, such as a GitHub rate limit, are listed under
[Getting the `mur` binary](../reference/cli.md#deploy-mur-binary).

---

## Reference: deploying a capsule that spawns

A capsule that declares `capabilities.spawn.allow` delegates tasks to sub-capsules through the
`mur-roost` daemon. Deploy runs a `mur-roost` of its own on the VM as a second service,
`mur-<deployment ID>-roost.service`, and starts the capsule only once the daemon answers. The daemon
resolves the capsule and each sub-capsule from the VM's store, so deploy uploads them from your
global store, `~/.murmur/artifacts`, the store a local run of the capsule reads.

1. Add [`runtime: capsule` and `execution: static`](../reference/manifest.md#artifact-manifest) to
   the top of the capsule's `murmur.yaml`, so that `mur build` can package a capsule that has no
   `.wasm` file of its own:

    ```yaml
    name: my-agent
    version: "0.1.0"
    runtime: capsule
    execution: static
    ```

    Then build it and install it into the global store:

    ```bash
    mur build
    mur install -g ./my-agent-0.1.0.mur.zip
    ```

2. Install every sub-capsule its `spawn.allow` names, and theirs in turn, the same way. Rebuild and
   reinstall a capsule after you edit its manifest. Deploy uploads
   every installed version of each, with the artifacts each one declares. A missing one is refused
   with `E-REG-001`, naming it and the capsule whose `spawn.allow` names it, before anything is sent.

3. Deploy as before. With a released `mur`, deploy downloads the `mur-roost` of the same release.
   With a development build, put `mur-roost` beside the `mur` you pass, or name it:

    ```bash
    cargo build --release --target x86_64-unknown-linux-musl -p murmur-cli -p mur-roost
    mur deploy run \
      --host 203.0.113.10 \
      --port 8080 \
      --ssh-user ubuntu \
      --env ANTHROPIC_API_KEY=sk-ant-... \
      --mur-binary ./target/x86_64-unknown-linux-musl/release/mur
    ```

    A `--mur-binary` with no `mur-roost` beside it is refused with `E-DEPLOY-006`; pass
    `--roost-binary <path>` to name one elsewhere.

If `mur-roost` crashes, the VM restarts it and the capsule with it. `mur destroy` stops both
services and removes `mur-roost` with the deployment's files. See
[A capsule that spawns](../reference/cli.md#deploy-spawn) for the daemon's port, its unit file and
how the capsule's service is bound to it.

### Give each sub-capsule its provider key { #spawn-keys }

A sub-capsule does not read the deployment's `.env`. Its runtime resolves its own
`gateway.api_key: ${ANTHROPIC_API_KEY}` from `credentials.ANTHROPIC_API_KEY` in
`/root/.murmur/config.yaml` on the VM: the capsule's service runs with `HOME=/root`, and every
sub-capsule it starts runs with the same `HOME`. The key reaches no WASM component and needs no
`capabilities.env.allow` entry.

1. Declare the key in each sub-capsule as Step 2 declares it in the capsule. For a sub-capsule
   `my-worker`, create its `murmur.yaml`, then build it with `mur build` and install it with
   `mur install -g` as above, which installs it as `local/my-worker`:

    ```yaml
    name: my-worker
    version: "0.1.0"
    runtime: capsule
    execution: static

    artifacts:
      - name: murmur/driver-anthropic
        version: "{{ v.murmur_driver_anthropic }}"
        runtime: driver
        gateway:
          endpoint: https://api.anthropic.com
          api_key: ${ANTHROPIC_API_KEY}

    inference:
      transport: http
      model: {{ v.model_anthropic }}
      driver:
        artifact: murmur/driver-anthropic
    ```

    The capsule keeps Step 2's `artifacts:` entry and names the sub-capsule:

    ```yaml
    capabilities:
      spawn:
        allow: [local/my-worker]
    ```

2. Deploy as above, with `--env ANTHROPIC_API_KEY=sk-ant-...`. The capsule reads its own key from
   there when it starts.

3. Once `mur deploy run` has succeeded, create a `vm-config.yaml` file on your machine:

    ```yaml
    credentials:
      ANTHROPIC_API_KEY: sk-ant-...
    ```

    Write it to the VM. The key travels on stdin, so it appears on no command line there:

    ```bash
    ssh ubuntu@203.0.113.10 "sudo -H sh -c 'umask 077 && cat > /root/.murmur/config.yaml'" < vm-config.yaml
    ```

    The file lands with mode `600`. On a VM that logs in as `root`, leave out `sudo -H`. The command
    replaces the whole file, so put every credential the sub-capsules name in `vm-config.yaml`.
    Then delete `vm-config.yaml`.

| When | What happens to the key |
|---|---|
| Before the first deploy | Do not create `/root/.murmur` yourself. The first deploy creates it and notes that it did, so the last `mur destroy` removes it. A `/root/.murmur` that was there before stays on the VM after `mur destroy`, key included |
| Between the deploy and writing the file | A delegation does not start: `delegate-task` answers `status: failed`, quoting the sub-capsule's `E-MAN-003`, which names `credentials.ANTHROPIC_API_KEY` in `/root/.murmur/config.yaml` |
| You rotate it | Run the `ssh` command again with the new key. A sub-capsule reads the entry before each request that sends it, so it uses the new key without a restart; see [Rotating a key](../reference/config.md#credentials-rotation) |
| The capsule restarts | From then on it reads its key from the entry too, in place of the `.env` value |
| `mur deploy run --replace` | `/root/.murmur` stays, and the key with it |
| `mur destroy` of the last deployment on the VM | `/root/.murmur` is removed, and the key with it |

`capabilities.env.allow` is the other way to hand a sub-capsule a variable, and it does not suit a
provider key:

| Route | Result |
|---|---|
| `credentials.ANTHROPIC_API_KEY` in `/root/.murmur/config.yaml` | Works. No WASM component sees the key, and nothing warns |
| `capabilities.env.allow: [ANTHROPIC_API_KEY]` in both manifests | Refused with [`E-CAP-016`](../reference/diagnostics.md#e-cap-016): the credential backstop removes `ANTHROPIC_API_KEY`, and every name ending in `_API_KEY`, from every WASM component's environment, so the grant would deliver nothing |
| A name the backstop keeps, such as `WORKER_ANTHROPIC_KEY`, in both manifests' `capabilities.env.allow` and in the sub-capsule's `gateway.api_key: ${WORKER_ANTHROPIC_KEY}`, passed with `--env WORKER_ANTHROPIC_KEY=...` | Works, but every WASM component of the capsule and of the sub-capsule can read the key, and [`W-SEC-024`](../reference/diagnostics.md#w-sec-024) warns of it |

`mur doctor`, run beside the capsule's `murmur.yaml`, shows both. With `ANTHROPIC_API_KEY`:

```text
[mur doctor] error[E-CAP-016]: capabilities.env.allow names 'ANTHROPIC_API_KEY' (credential backstop pattern 'ANTHROPIC_API_KEY'); these entries are removed from every guest environment before any guest is built, so the grant would deliver nothing
```

With `WORKER_ANTHROPIC_KEY`:

```text
[capsule-runtime] warning[W-SEC-024]: capabilities.env.allow names 'WORKER_ANTHROPIC_KEY', a credential-shaped variable the credential backstop does not drop — every WASM guest this capsule runs observes the host's value. murmur does not broker this secret and cannot withdraw it, and lifecycle.after_task: sleep keeps this capsule alive past the task that launched it, so it holds that value with nothing left waiting on it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-024)
```

### The door of a capsule that spawns { #spawn-door }

A capsule that spawns cannot declare `network.authentication`. Each sub-capsule posts its outcome
to the capsule's door, and no sub-capsule can be given a token for it. `mur doctor` beside a
manifest that declares both shows the refusal:

```text
error[E-MAN-003]: murmur.yaml: invalid network config for 'network.authentication': cannot be declared together with capabilities.spawn.allow: a delegated child posts its outcome to this door, and a delegated child cannot yet be issued a token for this door
```

So the door answers every caller that reaches the port. In place of the `door:` line,
`mur deploy run` prints [`W-SEC-032`](../reference/diagnostics.md#w-sec-032) on stderr, naming the
methods any caller can call: `SendMessage`, `SendStreamingMessage`, `murmur.WatchSession`,
`GetTask`, `ListTasks`, `CancelTask`, `SubscribeToTask` and `murmur.StopSession`. Anyone who reaches
the port can:

- start tasks, which spend your provider key through the capsule and every sub-capsule it delegates
  to
- read and watch every task
- cancel any task, and end the capsule's session with `murmur.StopSession`

The cloud firewall of Step 4 is what keeps other callers out:

1. Allow the `--port` port only from the addresses that must call the capsule, each as `<IP>/32`.
   Include your own address: deploy checks the port from your machine, and fails with
   `E-DEPLOY-015` when it does not answer.
2. Or keep the port off the public internet: serve the VM on a private network, and deploy with
   [`--reach-check`](#step-4-open-the-ports-in-the-cloud-firewall).

---

## Reference: pinning the `mur` version

To install a release other than your own `mur`'s version on the VM, set `deploy.mur_version`:

```yaml
deploy:
  mur_version: "X.Y.Z"
```

Deploy downloads that release and caches it in `~/.murmur/bin/`. `mur run` reads nothing in
`deploy:`, so the pin has no effect on local runs. Pin a release after 0.14.0: an older `mur` does
not accept `mur run --port`, so a deploy given `--port` is refused with `E-DEPLOY-011` and nothing
starts.

---

## Summary

| Feature | How it works |
|---|---|
| Getting it | A release after 0.14.0 includes `mur deploy`; `mur beta list` shows `mur-deploy` as `built in`; `mur beta enable mur-deploy` turns it on |
| VM | Ubuntu 22.04 or 24.04 LTS on x86_64 with systemd, created by you; login `root` or a passwordless-`sudo` user such as AWS's `ubuntu` (`--ssh-user ubuntu`), with a key |
| Cloud firewall | Open TCP 22 and the `--port` port before deploying; deploy handles `ufw` on the VM, and fails with `E-DEPLOY-015` when the port does not answer from your machine |
| Private network | `--reach-check '<command>'` replaces the check from your machine; exit `0` means reachable |
| Manifest | `lifecycle` `queue` + `sleep` keeps the capsule up (else `W-DEPLOY-003`); `network.authentication` makes the door ask for a token (else `W-SEC-032`); a capsule that spawns cannot declare it (`E-MAN-003`) |
| Command | `mur deploy run --host <ip> --port <port> [--ssh-user ubuntu] --env KEY=VALUE` |
| Output | Progress on stderr in a terminal; on stdout the box, or three plain lines when piped, then the `door:` line; `--json` for scripts |
| Service | `mur-<deployment ID>.service` under the VM's systemd, files in `/root/mur-<id>/`; restarted 2 s after a crash, started at boot, left ended when the capsule ends on its own |
| Token | Read on the VM with the `door:` line's `ssh … /usr/local/bin/mur token` command; the same after every restart and reboot; sent as `Authorization: Bearer <token>`; no token, `401` |
| Agent card | `/.well-known/agent-card.json` answers without a token and advertises the bearer scheme |
| Failed deploy | A deploy that fails, or is stopped with Ctrl-C, removes its files and `.env` from the VM and records nothing; see [A failed or interrupted deploy](../reference/cli.md#deploy-failure) |
| SSH host key | Pinned in `~/.murmur/known_hosts` on first contact; a changed key is refused with `E-DEPLOY-016` until `--accept-host-key SHA256:<fingerprint>`, checked on the VM itself |
| One host, one deployment | A second deploy to a VM is refused with `E-DEPLOY-012`, by whatever name `--host` reaches it; `--replace` deploys in its place: the first is stopped only once the uploads are done, torn down once the new one is recorded, and started again when the new one fails |
| List | `mur deploy ls` asks each door now: `running`, `ended`, `not answering` or `unknown (unreachable)`; `--no-check` shows the recorded status |
| Tear down | `mur destroy <id>` stops the service and removes its unit file, copies the session records to `~/.murmur/records/deployments/<id>/`, removes the port forward, the `ufw` rule, `/root/mur-<id>/`, `/root/mur-<id>-state/` and the records, and, as the last deployment on the VM, `/usr/local/bin/mur` and `/root/.murmur/`; then the record. A failed step keeps the record (`E-DEPLOY-013`) |
| VM deletion | In your provider's console, with the firewall rules |
| Development builds | A `-dev` `mur` has no release to install: pass `--mur-binary`, or `E-DEPLOY-006` |
| A capsule that spawns | Install it and its sub-capsules with `mur install -g` first; deploy uploads them and runs `mur-roost` as `mur-<deployment ID>-roost.service` beside it, from beside `--mur-binary` or `--roost-binary` for a dev build. After the deploy, write each sub-capsule's provider key as `credentials.<NAME>` into `/root/.murmur/config.yaml` on the VM, sent on stdin; `mur destroy` removes it. Its door takes no token (`W-SEC-032`): open the port only to the addresses that call it |
