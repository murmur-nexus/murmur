#!/usr/bin/env bash
#
# deploy-provider-check.sh — rent one VM from a cloud provider with the provider's own CLI,
# run the real `mur deploy run` against it, send the capsule a task, run `mur destroy`, delete
# every cloud resource the run created, and list the account to show nothing is left.
#
# mur provisions nothing: deploy works on a Linux VM you already run. This script is the check
# that it does on a VM rented from each provider, and that every billed resource goes away.
# Run it from a project directory holding the manifest to deploy. It costs money: one
# smallest-size VM for a few minutes.
#
# Usage:
#   scripts/deploy-provider-check.sh --provider aws|hetzner|digitalocean --region <region> --confirm
#       [--manifest PATH] [--env-file PATH] [--mur PATH] [--mur-binary PATH] [--ssh-user USER]
#       [--port PORT] [--allow-cidr CIDR] [--size SIZE] [--image IMAGE] [--stay-up-secs N]
#       [--door-token-env NAME]
#   scripts/deploy-provider-check.sh --help
#
#   --provider        aws, hetzner or digitalocean (required)
#   --region          the provider's region; for Hetzner a location such as fsn1 (required,
#                     no default)
#   --confirm         create billed resources; without it the script prints what it would
#                     create and exits 2
#   --manifest        the manifest to deploy (default ./murmur.yaml)
#   --env-file        passed to `mur deploy run --env-file`
#   --mur             the mur to run (default `mur` on PATH); it needs mur-deploy compiled in
#                     (--features beta-mur-deploy) and enabled (mur beta enable mur-deploy)
#   --mur-binary      passed to `mur deploy run --mur-binary` (a dev build cannot download its
#                     own release)
#   --ssh-user        default ubuntu for aws, root for hetzner and digitalocean
#   --port            the capsule's port, passed to `mur deploy run --port` and opened in the
#                     cloud firewall (default 18080)
#   --allow-cidr      who may reach ports 22 and --port (default this machine's public IPv4
#                     as /32, from https://checkip.amazonaws.com)
#   --size, --image   defaults: aws t3.small and the Canonical Ubuntu 24.04 amd64 AMI from the
#                     SSM parameter /aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id;
#                     hetzner cx23 and ubuntu-24.04; digitalocean s-1vcpu-1gb and ubuntu-24-04-x64
#   --stay-up-secs    how long after the deploy the capsule must still answer (default 60)
#   --door-token-env  name of a variable holding a bearer token, sent on every door request,
#                     for a manifest that declares network.authentication
#
# Credentials, which must be set explicitly in the environment (a default profile or a CLI
# config file alone is refused):
#   aws           AWS_PROFILE, or both AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY
#   hetzner       HCLOUD_TOKEN
#   digitalocean  DIGITALOCEAN_ACCESS_TOKEN
#
# What a run creates, each named murmur-check-<run id>, where the run id is
# mpc-<UTC yyyymmddThhmmss>-<6 hex>:
#   aws           a key pair, a security group in the default VPC and one instance, all tagged
#                 murmur-check=<run id> (the instance's volume and network interface too)
#   hetzner       an SSH key, a firewall and one server, all labelled murmur-check=<run id>
#   digitalocean  the tag murmur-check:<run id>, an SSH key (named only: keys take no tag),
#                 one droplet carrying the tag, and a cloud firewall (named only)
# Each one is written to a ledger in the scratch directory the moment the provider confirms
# it. On exit, failure, Ctrl-C or hangup the script adds to the ledger anything the provider
# lists under the run id that it never got an answer for, then deletes every entry.
#
# Environment:
#   MURMUR_CHECK_POLL_SECS      poll interval of every wait (default 5)
#   MURMUR_CHECK_DEADLINE_SECS  replaces every wait's deadline (defaults: 300 s for the
#                               instance to run and for SSH, 600 s for each teardown wait)
#
# The last stdout line is always the result:
#   provider=<p> region=<r> run=<id> provision=<ok|fail|skip> deploy=<..> stays_up=<..>
#   task=<..> destroy=<..> teardown=<ok|fail> leaks=<n> result=<PASS|FAIL> [step=<first failed>]
#
# Exit codes:
#   0  result=PASS, or --help
#   1  result=FAIL: a step failed, the run was interrupted, or a resource is left behind
#   2  refused before any provider call: bad usage, a missing credential, region, tool,
#      manifest or mur-deploy, or no --confirm

set -euo pipefail

PROG="deploy-provider-check"
TAG_KEY="murmur-check"
TASK_TEXT="When I say Ping you say?"
AWS_AMI_PARAM="/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id"
CRED_VARS="AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN HCLOUD_TOKEN DIGITALOCEAN_ACCESS_TOKEN"

usage() {
    sed -n '2,/^$/p' "$0" | sed -e 's/^# \{0,1\}//' -e '/^$/d'
}

refuse() {
    echo "$PROG: refused: $*" >&2
    exit 2
}

# ---------------------------------------------------------------------------------------------
# Arguments
# ---------------------------------------------------------------------------------------------

PROVIDER=""
REGION=""
CONFIRM=0
MANIFEST="./murmur.yaml"
ENV_FILE=""
MUR="mur"
MUR_BINARY=""
SSH_USER=""
PORT="18080"
ALLOW_CIDR=""
SIZE=""
IMAGE=""
STAY_UP_SECS="60"
DOOR_TOKEN_ENV=""

need_value() {
    if [ "$2" -lt 2 ]; then
        echo "$PROG: $1 needs a value" >&2
        echo >&2
        usage >&2
        exit 2
    fi
}

while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --confirm) CONFIRM=1; shift; continue ;;
        --provider|--region|--manifest|--env-file|--mur|--mur-binary|--ssh-user|--port|\
        --allow-cidr|--size|--image|--stay-up-secs|--door-token-env)
            need_value "$1" $#
            case "$1" in
                --provider) PROVIDER="$2" ;;
                --region) REGION="$2" ;;
                --manifest) MANIFEST="$2" ;;
                --env-file) ENV_FILE="$2" ;;
                --mur) MUR="$2" ;;
                --mur-binary) MUR_BINARY="$2" ;;
                --ssh-user) SSH_USER="$2" ;;
                --port) PORT="$2" ;;
                --allow-cidr) ALLOW_CIDR="$2" ;;
                --size) SIZE="$2" ;;
                --image) IMAGE="$2" ;;
                --stay-up-secs) STAY_UP_SECS="$2" ;;
                --door-token-env) DOOR_TOKEN_ENV="$2" ;;
            esac
            shift 2 ;;
        *)
            echo "$PROG: unknown argument: $1" >&2
            echo >&2
            usage >&2
            exit 2 ;;
    esac
done

# ---------------------------------------------------------------------------------------------
# Refusals: everything here runs before any provider CLI is invoked
# ---------------------------------------------------------------------------------------------

case "$PROVIDER" in
    aws) CLI="aws"; DEFAULT_USER="ubuntu"; DEFAULT_SIZE="t3.small"; DEFAULT_IMAGE="" ;;
    hetzner) CLI="hcloud"; DEFAULT_USER="root"; DEFAULT_SIZE="cx23"; DEFAULT_IMAGE="ubuntu-24.04" ;;
    digitalocean) CLI="doctl"; DEFAULT_USER="root"; DEFAULT_SIZE="s-1vcpu-1gb"; DEFAULT_IMAGE="ubuntu-24-04-x64" ;;
    "") refuse "--provider is required: aws, hetzner or digitalocean" ;;
    *) refuse "unknown provider '$PROVIDER': use aws, hetzner or digitalocean" ;;
esac

[ -n "$REGION" ] || refuse "--region is required; there is no default region (for hetzner, a location such as fsn1)"

is_uint() { case "$1" in ''|*[!0-9]*) return 1 ;; *) return 0 ;; esac; }
if ! is_uint "$PORT" || [ "$PORT" -lt 1 ] || [ "$PORT" -gt 65535 ]; then
    refuse "--port must be a number from 1 to 65535, not '$PORT'"
fi
is_uint "$STAY_UP_SECS" || refuse "--stay-up-secs must be a whole number of seconds, not '$STAY_UP_SECS'"

POLL="${MURMUR_CHECK_POLL_SECS:-5}"
case "$POLL" in ''|*[!0-9.]*) refuse "MURMUR_CHECK_POLL_SECS must be a number of seconds, not '$POLL'" ;; esac
BOOT_DEADLINE="${MURMUR_CHECK_DEADLINE_SECS:-300}"
TEARDOWN_DEADLINE="${MURMUR_CHECK_DEADLINE_SECS:-600}"
is_uint "$BOOT_DEADLINE" || refuse "MURMUR_CHECK_DEADLINE_SECS must be a whole number of seconds"

case "$PROVIDER" in
    aws)
        if [ -z "${AWS_PROFILE:-}" ] && { [ -z "${AWS_ACCESS_KEY_ID:-}" ] || [ -z "${AWS_SECRET_ACCESS_KEY:-}" ]; }; then
            refuse "no AWS credentials in the environment: set AWS_PROFILE, or both AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY (a default profile alone does not count)"
        fi ;;
    hetzner)
        [ -n "${HCLOUD_TOKEN:-}" ] || refuse "no Hetzner credentials in the environment: set HCLOUD_TOKEN (an hcloud context alone does not count)" ;;
    digitalocean)
        [ -n "${DIGITALOCEAN_ACCESS_TOKEN:-}" ] || refuse "no DigitalOcean credentials in the environment: set DIGITALOCEAN_ACCESS_TOKEN (a doctl auth context alone does not count)" ;;
esac

for tool in "$CLI" ssh ssh-keygen curl python3; do
    command -v "$tool" >/dev/null 2>&1 || refuse "$tool is not on PATH"
done
command -v "$MUR" >/dev/null 2>&1 || refuse "mur ($MUR) is not on PATH; pass --mur PATH"

[ -f "$MANIFEST" ] || refuse "manifest $MANIFEST not found; run from the project directory or pass --manifest"
if [ -n "$ENV_FILE" ] && [ ! -f "$ENV_FILE" ]; then refuse "--env-file $ENV_FILE not found"; fi
if [ -n "$MUR_BINARY" ] && [ ! -f "$MUR_BINARY" ]; then refuse "--mur-binary $MUR_BINARY not found"; fi
if [ -n "$DOOR_TOKEN_ENV" ]; then
    case "$DOOR_TOKEN_ENV" in ''|[0-9]*|*[!A-Za-z0-9_]*) refuse "--door-token-env takes a variable name, not '$DOOR_TOKEN_ENV'" ;; esac
    eval "door_token_value=\${$DOOR_TOKEN_ENV:-}"
    [ -n "$door_token_value" ] || refuse "--door-token-env names $DOOR_TOKEN_ENV, which is not set"
fi

if ! "$MUR" deploy ls --no-check >/dev/null 2>&1 </dev/null; then
    refuse "$MUR has no 'mur deploy': build it with --features beta-mur-deploy and run 'mur beta enable mur-deploy'"
fi

if [ -z "$ALLOW_CIDR" ]; then
    my_ip="$(curl -fsS --max-time 10 https://checkip.amazonaws.com 2>/dev/null </dev/null | tr -d '[:space:]' || true)"
    [ -n "$my_ip" ] || refuse "could not find this machine's public IPv4 at https://checkip.amazonaws.com; pass --allow-cidr"
    ALLOW_CIDR="$my_ip/32"
fi
cidr_re='^([0-9]{1,3}\.){3}[0-9]{1,3}/[0-9]{1,2}$'
[[ "$ALLOW_CIDR" =~ $cidr_re ]] || refuse "--allow-cidr must be an IPv4 CIDR such as 203.0.113.7/32, not '$ALLOW_CIDR'"

SSH_USER="${SSH_USER:-$DEFAULT_USER}"
SIZE="${SIZE:-$DEFAULT_SIZE}"
IMAGE="${IMAGE:-$DEFAULT_IMAGE}"

print_plan() {
    local image_desc="$IMAGE"
    if [ -z "$image_desc" ]; then
        image_desc="the Canonical Ubuntu 24.04 amd64 AMI from SSM parameter $AWS_AMI_PARAM"
    fi
    echo "$PROG plan: provider $PROVIDER, region $REGION"
    echo "  every resource is named murmur-check-<run id>; ports 22 and $PORT open to $ALLOW_CIDR only"
    case "$PROVIDER" in
        aws)
            echo "  creates: key pair (tagged $TAG_KEY=<run id>)"
            echo "  creates: security group in the default VPC (tagged)"
            echo "  creates: instance, size $SIZE, image $image_desc, with a public IPv4 (tagged, with its volume and network interface)" ;;
        hetzner)
            echo "  creates: SSH key (labelled $TAG_KEY=<run id>)"
            echo "  creates: firewall (labelled)"
            echo "  creates: server, size $SIZE, image $image_desc, location $REGION (labelled; its primary IPv4 is deleted with it)" ;;
        digitalocean)
            echo "  creates: tag $TAG_KEY:<run id>"
            echo "  creates: SSH key (named only; keys take no tag)"
            echo "  creates: droplet, size $SIZE, image $image_desc, region $REGION (tagged)"
            echo "  creates: cloud firewall applied to the droplet (named only)" ;;
    esac
    echo "  then: mur deploy run as $SSH_USER, a ${STAY_UP_SECS} s stay-up check, one task, mur destroy,"
    echo "        and deletes every resource above, then lists the account for leftovers"
    echo "  billed: the provider bills the VM for the minutes it runs (usually a few minutes)"
}

if [ "$CONFIRM" != 1 ]; then
    print_plan
    refuse "--confirm not given; nothing was created"
fi

# ---------------------------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------------------------

# Replace the value of every credential variable in stdin with ***.
REDACT_PY='
import os, sys
text = sys.stdin.read()
for name in sys.argv[1:]:
    value = os.environ.get(name, "")
    if len(value) >= 4:
        text = text.replace(value, "***")
sys.stdout.write(text)
'
redact() {
    local names="$CRED_VARS"
    if [ -n "$DOOR_TOKEN_ENV" ]; then names="$names $DOOR_TOKEN_ENV"; fi
    # shellcheck disable=SC2086
    python3 -I -c "$REDACT_PY" $names
}

# json_get PATH < file: print the value at a dotted path. A segment is a key, a list index, or
# ?key=value (the first list element whose key equals value). Exit 1 when it is missing or empty.
JSON_GET_PY='
import json, sys
try:
    v = json.load(sys.stdin)
except ValueError:
    sys.exit(1)
for seg in [s for s in sys.argv[1].split(".") if s]:
    if seg.startswith("?") and isinstance(v, list):
        key, _, want = seg[1:].partition("=")
        v = next((e for e in v if isinstance(e, dict) and str(e.get(key)) == want), None)
    elif isinstance(v, list):
        try:
            v = v[int(seg)]
        except (ValueError, IndexError):
            sys.exit(1)
    elif isinstance(v, dict):
        v = v.get(seg)
    else:
        sys.exit(1)
    if v is None:
        sys.exit(1)
if v is None or v == "":
    sys.exit(1)
print(json.dumps(v) if isinstance(v, (dict, list)) else v)
'
json_get() { python3 -I -c "$JSON_GET_PY" "$1"; }

# cloud CMD ARGS...: run a provider CLI with stdout in $OUT and stderr in $ERR.
cloud() {
    "$@" >"$OUT" 2>"$ERR" </dev/null
}
# The first lines of the last provider call's stderr, credentials removed.
last_error() {
    local msg
    msg="$(head -c 600 "$ERR" 2>/dev/null | tr '\n' ' ' | redact)"
    [ -n "$msg" ] || msg="the command failed with no message"
    printf '%s' "$msg"
}

aws_() { cloud aws "$@" --region "$REGION" --output json; }
hc_() { cloud hcloud "$@"; }
do_() { cloud doctl "$@"; }

now() { date +%s; }

ledger_add() {
    printf '%s %s %s\n' "$1" "$2" "$3" >>"$LEDGER"
    echo "created $PROVIDER $1 $2 ($3)"
}

# ---------------------------------------------------------------------------------------------
# Run id, scratch directory, trap
# ---------------------------------------------------------------------------------------------

RUN_ID="mpc-$(date -u +%Y%m%dT%H%M%S)-$(python3 -I -c 'import secrets; print(secrets.token_hex(3))')"
NAME="murmur-check-$RUN_ID"
SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/murmur-check-$RUN_ID.XXXXXX")"
KEY="$SCRATCH/id_ed25519"
KNOWN_HOSTS="$SCRATCH/known_hosts"
LEDGER="$SCRATCH/ledger"
OUT="$SCRATCH/out"
ERR="$SCRATCH/err"
: >"$LEDGER"
: >"$KNOWN_HOSTS"
echo "run=$RUN_ID scratch=$SCRATCH"

ST_PROVISION="skip"; ST_DEPLOY="skip"; ST_STAYS_UP="skip"; ST_TASK="skip"; ST_DESTROY="skip"
ST_TEARDOWN="ok"; LEAKS=0
FAILED_STEP=""; CURRENT_STEP=""
DEPLOY_ID=""; DOOR_URL=""; DESTROY_RAN=0
TEARDOWN_STARTED=0
IP=""

set_status() {
    case "$1" in
        provision) ST_PROVISION="$2" ;;
        deploy) ST_DEPLOY="$2" ;;
        stays_up) ST_STAYS_UP="$2" ;;
        task) ST_TASK="$2" ;;
        destroy) ST_DESTROY="$2" ;;
    esac
}

# fail STEP MESSAGE: mark the step failed and exit; the EXIT trap tears down.
fail() {
    set_status "$1" fail
    [ -n "$FAILED_STEP" ] || FAILED_STEP="$1"
    echo "step $1 failed: $2" >&2
    exit 1
}

on_signal() {
    [ "$TEARDOWN_STARTED" = 1 ] && return 0
    echo "$PROG: interrupted ($1); tearing down" >&2
    [ -n "$CURRENT_STEP" ] && set_status "$CURRENT_STEP" fail
    FAILED_STEP="interrupted"
    exit 1
}

# SIGPIPE stays ignored: a Ctrl-C also kills a `| tee`, and the teardown must outlive its output.
trap '' PIPE
trap 'on_exit' EXIT
trap 'on_signal INT' INT
trap 'on_signal TERM' TERM
trap 'on_signal HUP' HUP

# ---------------------------------------------------------------------------------------------
# Listing: one normalised row per resource, "<id>\t<name>\t<run id or empty>". A resource
# belongs to a run by its tag or label, by its murmur-check-<run id> name, or by being attached
# to an instance in this run's ledger (volumes, network interfaces, IPs).
# ---------------------------------------------------------------------------------------------

NORMALIZE_PY='
import json, os, sys
provider, kind = sys.argv[1], sys.argv[2]
current = os.environ["MPC_RUN_ID"]
ours = set(os.environ.get("MPC_INSTANCES", "").split())
TAG, PREFIX = "murmur-check", "murmur-check-"
data = json.load(sys.stdin)

def from_name(name):
    return name[len(PREFIX):] if isinstance(name, str) and name.startswith(PREFIX) else ""

def aws_tags(tags):
    return {t.get("Key"): t.get("Value") for t in (tags or []) if isinstance(t, dict)}

rows = []
def add(rid, name, run, related=()):
    if not run and any(str(r) in ours for r in related if r):
        run = current
    name = "-" if not name else "_".join(str(name).split())
    rows.append((str(rid), name, run or ""))

def tagged(tags, name):
    return tags.get(TAG) or from_name(tags.get("Name")) or from_name(name)

if provider == "aws":
    if kind == "instance":
        for res in data.get("Reservations", []):
            for i in res.get("Instances", []):
                if (i.get("State") or {}).get("Name") == "terminated":
                    continue
                t = aws_tags(i.get("Tags"))
                add(i["InstanceId"], t.get("Name"), tagged(t, None), [i["InstanceId"]])
    elif kind == "key-pair":
        for k in data.get("KeyPairs", []):
            t = aws_tags(k.get("Tags"))
            add(k.get("KeyPairId") or k.get("KeyName"), k.get("KeyName"), tagged(t, k.get("KeyName")))
    elif kind == "security-group":
        for g in data.get("SecurityGroups", []):
            t = aws_tags(g.get("Tags"))
            add(g["GroupId"], g.get("GroupName"), tagged(t, g.get("GroupName")))
    elif kind == "elastic-ip":
        for a in data.get("Addresses", []):
            t = aws_tags(a.get("Tags"))
            add(a.get("AllocationId") or a.get("PublicIp"), a.get("PublicIp"), tagged(t, None), [a.get("InstanceId")])
    elif kind == "network-interface":
        for n in data.get("NetworkInterfaces", []):
            t = aws_tags(n.get("TagSet"))
            add(n["NetworkInterfaceId"], t.get("Name"), tagged(t, None), [(n.get("Attachment") or {}).get("InstanceId")])
    elif kind == "volume":
        for v in data.get("Volumes", []):
            t = aws_tags(v.get("Tags"))
            add(v["VolumeId"], t.get("Name"), tagged(t, None), [a.get("InstanceId") for a in v.get("Attachments") or []])
elif provider == "hetzner":
    for r in data or []:
        labels = r.get("labels") or {}
        related = []
        if kind == "primary-ip" and r.get("assignee_type", "server") == "server":
            related = [r.get("assignee_id")]
        elif kind == "volume":
            related = [r.get("server"), (r.get("assignee") or {}).get("id")]
        elif kind == "server":
            related = [r.get("id")]
        add(r["id"], r.get("name"), labels.get(TAG) or from_name(r.get("name")), related)
elif provider == "digitalocean":
    for r in data or []:
        if kind == "tag":
            name = r.get("name", "")
            if name.startswith(TAG + ":"):
                add(name, name, name[len(TAG) + 1:])
            continue
        run = ""
        for t in r.get("tags") or []:
            if isinstance(t, str) and t.startswith(TAG + ":"):
                run = t[len(TAG) + 1:]
        run = run or from_name(r.get("name"))
        if kind == "droplet":
            add(r["id"], r.get("name"), run, [r.get("id")])
        elif kind in ("ssh-key", "firewall"):
            add(r["id"], r.get("name"), run)
        elif kind == "reserved-ip":
            add(r.get("ip"), r.get("ip"), run, [(r.get("droplet") or {}).get("id")])
        elif kind == "volume":
            add(r["id"], r.get("name"), run, r.get("droplet_ids") or [])
for row in rows:
    print("\t".join(row))
'

# list_kind KIND: print normalised rows for every resource of KIND in the account (region).
list_kind() {
    case "$PROVIDER:$1" in
        aws:instance) aws_ ec2 describe-instances ;;
        aws:key-pair) aws_ ec2 describe-key-pairs ;;
        aws:security-group) aws_ ec2 describe-security-groups ;;
        aws:elastic-ip) aws_ ec2 describe-addresses ;;
        aws:network-interface) aws_ ec2 describe-network-interfaces ;;
        aws:volume) aws_ ec2 describe-volumes ;;
        hetzner:server) hc_ server list -o json ;;
        hetzner:ssh-key) hc_ ssh-key list -o json ;;
        hetzner:firewall) hc_ firewall list -o json ;;
        hetzner:primary-ip) hc_ primary-ip list -o json ;;
        hetzner:volume) hc_ volume list -o json ;;
        digitalocean:droplet) do_ compute droplet list --output json ;;
        digitalocean:ssh-key) do_ compute ssh-key list --output json ;;
        digitalocean:firewall) do_ compute firewall list --output json ;;
        digitalocean:reserved-ip) do_ compute reserved-ip list --output json ;;
        digitalocean:volume) do_ compute volume list --output json ;;
        digitalocean:tag) do_ compute tag list --output json ;;
        *) echo "unknown kind $1" >"$ERR"; return 1 ;;
    esac || return 1
    MPC_RUN_ID="$RUN_ID" MPC_INSTANCES="$(ledger_instances)" \
        python3 -I -c "$NORMALIZE_PY" "$PROVIDER" "$1" <"$OUT" 2>"$ERR"
}

ledger_instances() {
    awk '$1 == "instance" || $1 == "server" || $1 == "droplet" { print $2 }' "$LEDGER" | tr '\n' ' '
}

# exists KIND ID: 0 when the provider lists it, 1 when it does not, 2 when listing failed.
exists() {
    local rows
    rows="$(list_kind "$1")" || return 2
    printf '%s\n' "$rows" | awk -F '\t' -v id="$2" '$1 == id { found = 1 } END { exit found ? 0 : 1 }'
}

# ---------------------------------------------------------------------------------------------
# Teardown
# ---------------------------------------------------------------------------------------------

delete_call() {
    case "$PROVIDER:$1" in
        aws:instance) aws_ ec2 terminate-instances --instance-ids "$2" ;;
        aws:security-group) aws_ ec2 delete-security-group --group-id "$2" ;;
        aws:key-pair) aws_ ec2 delete-key-pair --key-pair-id "$2" ;;
        hetzner:server) hc_ server delete "$2" ;;
        hetzner:firewall) hc_ firewall delete "$2" ;;
        hetzner:ssh-key) hc_ ssh-key delete "$2" ;;
        digitalocean:droplet) do_ compute droplet delete "$2" --force ;;
        digitalocean:firewall) do_ compute firewall delete "$2" --force ;;
        digitalocean:ssh-key) do_ compute ssh-key delete "$2" --force ;;
        digitalocean:tag) do_ compute tag delete "$2" --force ;;
        *) echo "no delete command for $1" >"$ERR"; return 1 ;;
    esac
}

# delete_one KIND ID: delete, then wait until the provider no longer lists it. A delete the
# provider refuses (a firewall still attached, a security group still in use) is retried
# until the deadline.
delete_one() {
    local kind="$1" id="$2" deadline reason="" deleted=1 state
    deadline=$(( $(now) + TEARDOWN_DEADLINE ))
    while :; do
        if [ "$deleted" != 0 ]; then
            if delete_call "$kind" "$id"; then
                deleted=0
            else
                reason="$(last_error)"
            fi
        fi
        exists "$kind" "$id" && state=0 || state=$?
        if [ "$state" = 1 ]; then
            echo "deleted $PROVIDER $kind $id"
            return 0
        fi
        if [ "$state" = 2 ]; then reason="could not list ${kind}s: $(last_error)"; fi
        if [ "$(now)" -ge "$deadline" ]; then
            if [ "$deleted" = 0 ] && [ "$state" = 0 ]; then
                reason="the delete was accepted but the provider still lists it after ${TEARDOWN_DEADLINE} s"
            fi
            echo "could not delete $PROVIDER $kind $id: ${reason:-it is still listed}"
            return 1
        fi
        sleep "$POLL"
    done
}

# The kinds the script creates itself, and so has to delete.
created_kinds() {
    case "$PROVIDER" in
        aws) echo "instance security-group key-pair" ;;
        hetzner) echo "server firewall ssh-key" ;;
        digitalocean) echo "droplet firewall ssh-key tag" ;;
    esac
}

# A provider can create a resource and the script never hear of it: the answer is lost to a
# network error, or Ctrl-C kills the CLI mid-call. Add each one listed under this run id to the
# ledger, so the teardown deletes it.
adopt_unrecorded() {
    local kind rows id name run
    for kind in $(created_kinds); do
        if ! rows="$(list_kind "$kind")"; then
            echo "could not list ${kind}s: $(last_error)"
            ST_TEARDOWN="fail"
            continue
        fi
        while IFS="$(printf '\t')" read -r id name run <&3; do
            [ "$run" = "$RUN_ID" ] || continue
            awk -v kind="$kind" -v id="$id" '$1 == kind && $2 == id { found = 1 } END { exit found ? 0 : 1 }' "$LEDGER" && continue
            printf '%s %s %s\n' "$kind" "$id" "$name" >>"$LEDGER"
            echo "found $PROVIDER $kind $id ($name), created without an answer"
        done 3<<<"$rows"
    done
}

teardown_resources() {
    local reversed="$SCRATCH/ledger.reversed" kind id name pass this
    awk '{ line[NR] = $0 } END { for (i = NR; i > 0; i--) print line[i] }' "$LEDGER" >"$reversed"
    # Instances first, so firewalls, security groups and keys are free to go; the tag last.
    for pass in instances rest tag; do
        while read -r kind id name <&3; do
            [ -n "$kind" ] || continue
            case "$kind" in
                instance|server|droplet) this=instances ;;
                tag) this=tag ;;
                *) this=rest ;;
            esac
            [ "$this" = "$pass" ] || continue
            delete_one "$kind" "$id" || ST_TEARDOWN="fail"
        done 3<"$reversed"
    done
}

leak_kinds() {
    case "$PROVIDER" in
        aws) echo "instance key-pair security-group elastic-ip network-interface volume" ;;
        hetzner) echo "server ssh-key firewall primary-ip volume" ;;
        digitalocean) echo "droplet ssh-key firewall reserved-ip volume" ;;
    esac
}

leak_check() {
    local kind rows count id name run
    echo "leak check: $PROVIDER $REGION, resources from run $RUN_ID still listed"
    for kind in $(leak_kinds); do
        if ! rows="$(list_kind "$kind")"; then
            echo "leak check: could not list ${kind}s: $(last_error)"
            ST_TEARDOWN="fail"
            continue
        fi
        count="$(printf '%s\n' "$rows" | awk -F '\t' -v run="$RUN_ID" 'NF >= 3 && $3 == run { n++ } END { print n + 0 }')"
        echo "leak check: $kind $count"
        LEAKS=$(( LEAKS + count ))
        printf '%s\n' "$rows" | while IFS="$(printf '\t')" read -r id name run; do
            [ -n "$id" ] || continue
            if [ "$run" = "$RUN_ID" ]; then
                echo "  left $PROVIDER $kind $id $name"
            elif [ -n "$run" ]; then
                echo "warning: earlier run $run left $kind $id"
            fi
        done
    done
}

run_destroy() {
    DESTROY_RAN=1
    CURRENT_STEP="destroy"
    echo "destroy: $MUR destroy $DEPLOY_ID"
    if "$MUR" destroy "$DEPLOY_ID" --ssh-key "$KEY" </dev/null; then
        ST_DESTROY="ok"
    else
        ST_DESTROY="fail"
        [ -n "$FAILED_STEP" ] || FAILED_STEP="destroy"
        echo "step destroy failed: mur destroy $DEPLOY_ID exited non-zero" >&2
    fi
}

on_exit() {
    local rc=$?
    [ "$TEARDOWN_STARTED" = 1 ] && return 0
    TEARDOWN_STARTED=1
    trap '' INT TERM HUP
    set +e
    # A step still current here was cut short, whatever the exit status says.
    if [ -z "$FAILED_STEP" ] && { [ -n "$CURRENT_STEP" ] || [ "$rc" != 0 ]; }; then
        FAILED_STEP="${CURRENT_STEP:-provision}"
        set_status "$FAILED_STEP" fail
    fi
    if [ -n "$DEPLOY_ID" ] && [ "$DESTROY_RAN" = 0 ]; then
        run_destroy
    fi
    echo "teardown: deleting what run $RUN_ID created"
    adopt_unrecorded
    teardown_resources
    leak_check

    local result="PASS"
    if [ "$ST_PROVISION" != ok ] || [ "$ST_DEPLOY" != ok ] || [ "$ST_STAYS_UP" != ok ] \
        || [ "$ST_TASK" != ok ] || [ "$ST_DESTROY" != ok ] || [ "$ST_TEARDOWN" != ok ] \
        || [ "$LEAKS" != 0 ] || [ -n "$FAILED_STEP" ]; then
        result="FAIL"
    fi
    if [ "$result" = FAIL ] && [ -z "$FAILED_STEP" ]; then
        local step value
        for step in provision:$ST_PROVISION deploy:$ST_DEPLOY stays_up:$ST_STAYS_UP task:$ST_TASK \
            destroy:$ST_DESTROY teardown:$ST_TEARDOWN; do
            value="${step#*:}"
            if [ "$value" != ok ]; then FAILED_STEP="${step%%:*}"; break; fi
        done
        FAILED_STEP="${FAILED_STEP:-leaks}"
    fi
    if [ "$result" = PASS ]; then
        rm -rf "$SCRATCH"
    else
        echo "scratch directory kept: $SCRATCH (the ledger and the run's SSH key)"
    fi
    local line="provider=$PROVIDER region=$REGION run=$RUN_ID provision=$ST_PROVISION deploy=$ST_DEPLOY stays_up=$ST_STAYS_UP task=$ST_TASK destroy=$ST_DESTROY teardown=$ST_TEARDOWN leaks=$LEAKS result=$result"
    [ "$result" = FAIL ] && line="$line step=$FAILED_STEP"
    echo "$line"
    [ "$result" = PASS ] && exit 0
    exit 1
}

# ---------------------------------------------------------------------------------------------
# Provisioning
# ---------------------------------------------------------------------------------------------

# wait_until DESCRIPTION DEADLINE FUNCTION: call FUNCTION until it succeeds or DEADLINE passes.
wait_until() {
    local what="$1" limit="$2" check="$3" deadline
    deadline=$(( $(now) + limit ))
    while ! "$check"; do
        if [ "$(now)" -ge "$deadline" ]; then
            echo "$what: not within ${limit} s" >&2
            return 1
        fi
        sleep "$POLL"
    done
}

aws_tag_spec() {
    # aws_tag_spec TYPE...: a --tag-specifications JSON list tagging each resource type.
    local spec="" type
    for type in "$@"; do
        [ -z "$spec" ] || spec="$spec,"
        spec="$spec{\"ResourceType\":\"$type\",\"Tags\":[{\"Key\":\"$TAG_KEY\",\"Value\":\"$RUN_ID\"},{\"Key\":\"Name\",\"Value\":\"$NAME\"}]}"
    done
    printf '[%s]' "$spec"
}

INSTANCE_ID=""
aws_instance_ready() {
    aws_ ec2 describe-instances --instance-ids "$INSTANCE_ID" || return 1
    local state
    state="$(json_get Reservations.0.Instances.0.State.Name <"$OUT")" || return 1
    [ "$state" = running ] || return 1
    IP="$(json_get Reservations.0.Instances.0.PublicIpAddress <"$OUT")" || return 1
}

provision_aws() {
    local id vpc
    if [ -z "$IMAGE" ]; then
        aws_ ssm get-parameter --name "$AWS_AMI_PARAM" || fail provision "reading the Ubuntu AMI id: $(last_error)"
        IMAGE="$(json_get Parameter.Value <"$OUT")" || fail provision "no AMI id in SSM parameter $AWS_AMI_PARAM"
        echo "image: $IMAGE"
    fi
    aws_ ec2 describe-vpcs --filters Name=is-default,Values=true || fail provision "finding the default VPC: $(last_error)"
    vpc="$(json_get Vpcs.0.VpcId <"$OUT")" || fail provision "region $REGION has no default VPC"

    aws_ ec2 import-key-pair --key-name "$NAME" --public-key-material "fileb://$KEY.pub" \
        --tag-specifications "$(aws_tag_spec key-pair)" || fail provision "importing the key pair: $(last_error)"
    id="$(json_get KeyPairId <"$OUT")" || fail provision "no KeyPairId in the import-key-pair answer"
    ledger_add key-pair "$id" "$NAME"

    aws_ ec2 create-security-group --group-name "$NAME" --description "murmur deploy-provider-check $RUN_ID" \
        --vpc-id "$vpc" --tag-specifications "$(aws_tag_spec security-group)" \
        || fail provision "creating the security group: $(last_error)"
    SG_ID="$(json_get GroupId <"$OUT")" || fail provision "no GroupId in the create-security-group answer"
    ledger_add security-group "$SG_ID" "$NAME"

    aws_ ec2 authorize-security-group-ingress --group-id "$SG_ID" --ip-permissions \
        "[{\"IpProtocol\":\"tcp\",\"FromPort\":22,\"ToPort\":22,\"IpRanges\":[{\"CidrIp\":\"$ALLOW_CIDR\"}]},{\"IpProtocol\":\"tcp\",\"FromPort\":$PORT,\"ToPort\":$PORT,\"IpRanges\":[{\"CidrIp\":\"$ALLOW_CIDR\"}]}]" \
        || fail provision "opening ports 22 and $PORT: $(last_error)"

    aws_ ec2 run-instances --image-id "$IMAGE" --instance-type "$SIZE" --count 1 --key-name "$NAME" \
        --network-interfaces "[{\"DeviceIndex\":0,\"AssociatePublicIpAddress\":true,\"DeleteOnTermination\":true,\"Groups\":[\"$SG_ID\"]}]" \
        --tag-specifications "$(aws_tag_spec instance volume network-interface)" \
        || fail provision "starting the instance: $(last_error)"
    INSTANCE_ID="$(json_get Instances.0.InstanceId <"$OUT")" || fail provision "no InstanceId in the run-instances answer"
    ledger_add instance "$INSTANCE_ID" "$NAME"

    wait_until "instance $INSTANCE_ID running with a public IPv4" "$BOOT_DEADLINE" aws_instance_ready \
        || fail provision "instance $INSTANCE_ID did not reach running with a public IPv4 within ${BOOT_DEADLINE} s"
}

# hetzner_record KIND: after a create, look the resource up by name and add it to the ledger, so
# a create that failed after the resource came into being is still deleted.
hetzner_record() {
    local kind="$1" id
    if hc_ "$kind" describe "$NAME" -o json && id="$(json_get id <"$OUT")"; then
        ledger_add "$kind" "$id" "$NAME"
        printf '%s' "$id" >"$SCRATCH/last_id"
        return 0
    fi
    return 1
}

SERVER_ID=""
hetzner_server_ready() {
    hc_ server describe "$SERVER_ID" -o json || return 1
    local state
    state="$(json_get status <"$OUT")" || return 1
    [ "$state" = running ] || return 1
    IP="$(json_get public_net.ipv4.ip <"$OUT")" || return 1
}

provision_hetzner() {
    local key_id fw_id create_ok
    hc_ ssh-key create --name "$NAME" --public-key-from-file "$KEY.pub" --label "$TAG_KEY=$RUN_ID" && create_ok=0 || create_ok=$?
    local create_err; create_err="$(last_error)"
    hetzner_record ssh-key || fail provision "creating the SSH key: $create_err"
    [ "$create_ok" = 0 ] || fail provision "creating the SSH key: $create_err"
    key_id="$(cat "$SCRATCH/last_id")"

    hc_ firewall create --name "$NAME" --label "$TAG_KEY=$RUN_ID" && create_ok=0 || create_ok=$?
    create_err="$(last_error)"
    hetzner_record firewall || fail provision "creating the firewall: $create_err"
    [ "$create_ok" = 0 ] || fail provision "creating the firewall: $create_err"
    fw_id="$(cat "$SCRATCH/last_id")"
    local p
    for p in 22 "$PORT"; do
        hc_ firewall add-rule "$fw_id" --direction in --protocol tcp --port "$p" --source-ips "$ALLOW_CIDR" \
            || fail provision "opening port $p in the firewall: $(last_error)"
    done

    hc_ server create --name "$NAME" --type "$SIZE" --image "$IMAGE" --location "$REGION" \
        --ssh-key "$key_id" --firewall "$fw_id" --label "$TAG_KEY=$RUN_ID" && create_ok=0 || create_ok=$?
    create_err="$(last_error)"
    hetzner_record server || fail provision "creating the server: $create_err"
    [ "$create_ok" = 0 ] || fail provision "creating the server: $create_err"
    SERVER_ID="$(cat "$SCRATCH/last_id")"

    wait_until "server $SERVER_ID running" "$BOOT_DEADLINE" hetzner_server_ready \
        || fail provision "server $SERVER_ID did not reach running with an IPv4 within ${BOOT_DEADLINE} s"
}

DROPLET_ID=""
do_droplet_ready() {
    do_ compute droplet get "$DROPLET_ID" --output json || return 1
    local state
    state="$(json_get 0.status <"$OUT")" || return 1
    [ "$state" = active ] || return 1
    IP="$(json_get '0.networks.v4.?type=public.ip_address' <"$OUT")" || return 1
}

provision_digitalocean() {
    local tag="$TAG_KEY:$RUN_ID" key_id fw_id
    do_ compute tag create "$tag" --output json || fail provision "creating the tag $tag: $(last_error)"
    ledger_add tag "$tag" "$tag"

    do_ compute ssh-key import "$NAME" --public-key-file "$KEY.pub" --output json \
        || fail provision "importing the SSH key: $(last_error)"
    key_id="$(json_get 0.id <"$OUT")" || fail provision "no id in the ssh-key import answer"
    ledger_add ssh-key "$key_id" "$NAME"

    do_ compute droplet create "$NAME" --region "$REGION" --size "$SIZE" --image "$IMAGE" \
        --ssh-keys "$key_id" --tag-names "$tag" --output json \
        || fail provision "creating the droplet: $(last_error)"
    DROPLET_ID="$(json_get 0.id <"$OUT")" || fail provision "no id in the droplet create answer"
    ledger_add droplet "$DROPLET_ID" "$NAME"

    do_ compute firewall create --name "$NAME" \
        --inbound-rules "protocol:tcp,ports:22,address:$ALLOW_CIDR protocol:tcp,ports:$PORT,address:$ALLOW_CIDR" \
        --outbound-rules "protocol:tcp,ports:all,address:0.0.0.0/0,address:::/0 protocol:udp,ports:all,address:0.0.0.0/0,address:::/0" \
        --droplet-ids "$DROPLET_ID" --output json \
        || fail provision "creating the firewall: $(last_error)"
    fw_id="$(json_get 0.id <"$OUT")" || fail provision "no id in the firewall create answer"
    ledger_add firewall "$fw_id" "$NAME"

    wait_until "droplet $DROPLET_ID active" "$BOOT_DEADLINE" do_droplet_ready \
        || fail provision "droplet $DROPLET_ID did not become active with a public IPv4 within ${BOOT_DEADLINE} s"
}

ssh_ready() {
    ssh -i "$KEY" -o BatchMode=yes -o StrictHostKeyChecking=accept-new \
        -o UserKnownHostsFile="$KNOWN_HOSTS" -o ConnectTimeout=10 "$SSH_USER@$IP" true \
        </dev/null >/dev/null 2>&1
}

# ---------------------------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------------------------

CURRENT_STEP="provision"
ssh-keygen -q -t ed25519 -N '' -C "murmur-check-$RUN_ID" -f "$KEY" </dev/null >/dev/null \
    || fail provision "ssh-keygen could not write $KEY"
case "$PROVIDER" in
    aws) provision_aws ;;
    hetzner) provision_hetzner ;;
    digitalocean) provision_digitalocean ;;
esac
echo "vm: $IP"
wait_until "ssh $SSH_USER@$IP" "$BOOT_DEADLINE" ssh_ready \
    || fail provision "ssh $SSH_USER@$IP did not answer within ${BOOT_DEADLINE} s"
ST_PROVISION="ok"

CURRENT_STEP="deploy"
set -- "$MUR" deploy run --host "$IP" --ssh-user "$SSH_USER" --ssh-key "$KEY" \
    --manifest "$MANIFEST" --port "$PORT" --json
if [ -n "$ENV_FILE" ]; then set -- "$@" --env-file "$ENV_FILE"; fi
if [ -n "$MUR_BINARY" ]; then set -- "$@" --mur-binary "$MUR_BINARY"; fi
echo "deploy: $*"
"$@" >"$SCRATCH/deploy.json" </dev/null || fail deploy "mur deploy run exited non-zero"
DEPLOY_ID="$(grep -v '^[[:space:]]*$' "$SCRATCH/deploy.json" | tail -n 1 | json_get deployment_id)" \
    || fail deploy "no deployment_id in mur deploy run --json output"
DOOR_URL="$(grep -v '^[[:space:]]*$' "$SCRATCH/deploy.json" | tail -n 1 | json_get url)" \
    || fail deploy "no url in mur deploy run --json output"
DOOR_URL="${DOOR_URL%/}"
echo "deployed: $DEPLOY_ID at $DOOR_URL"
ST_DEPLOY="ok"

HEADERS="$SCRATCH/door-headers"
: >"$HEADERS"
chmod 600 "$HEADERS"
if [ -n "$DOOR_TOKEN_ENV" ]; then
    printf 'Authorization: Bearer %s\n' "$door_token_value" >"$HEADERS"
fi

CURRENT_STEP="stays_up"
echo "stays_up: waiting ${STAY_UP_SECS} s, then GET $DOOR_URL/.well-known/agent-card.json"
sleep "$STAY_UP_SECS"
code="$(curl -sS --max-time 30 -H "@$HEADERS" -o /dev/null -w '%{http_code}' \
    "$DOOR_URL/.well-known/agent-card.json" </dev/null 2>"$ERR" || true)"
[ "$code" = 200 ] || fail stays_up "the agent card answered '${code:-nothing}' after ${STAY_UP_SECS} s, not 200 $(last_error)"
ST_STAYS_UP="ok"

CURRENT_STEP="task"
python3 -I -c '
import json, sys
print(json.dumps({"jsonrpc": "2.0", "id": 1, "method": "SendMessage", "params": {"message": {
    "messageId": sys.argv[1] + "-task", "role": "ROLE_USER", "parts": [{"text": sys.argv[2]}]}}}))
' "$RUN_ID" "$TASK_TEXT" >"$SCRATCH/task-request.json"
echo "task: SendMessage \"$TASK_TEXT\""
code="$(curl -sS --max-time 180 -X POST -H "@$HEADERS" -H 'Content-Type: application/json' \
    -H 'A2A-Version: 1.0' --data-binary "@$SCRATCH/task-request.json" -o "$SCRATCH/task-response.json" \
    -w '%{http_code}' "$DOOR_URL" </dev/null 2>"$ERR" || true)"
[ "$code" = 200 ] || fail task "SendMessage answered '${code:-nothing}', not 200 $(last_error)"
state="$(json_get result.task.status.state <"$SCRATCH/task-response.json" || true)"
answer="$(python3 -I -c '
import json, sys
try:
    task = json.load(sys.stdin)["result"]["task"]
except (ValueError, KeyError, TypeError):
    sys.exit(0)
parts = [p for a in task.get("artifacts") or [] for p in a.get("parts") or []]
parts += ((task.get("status") or {}).get("message") or {}).get("parts") or []
texts = [p["text"] for p in parts if isinstance(p, dict) and isinstance(p.get("text"), str)]
print(" ".join(" ".join(texts).split())[:400])
' <"$SCRATCH/task-response.json" || true)"
[ -z "$answer" ] || echo "answer: $answer"
[ "$state" = TASK_STATE_COMPLETED ] || fail task "the task ended ${state:-with no state}, not TASK_STATE_COMPLETED"
ST_TASK="ok"

run_destroy
CURRENT_STEP=""
# The EXIT trap deletes the cloud resources, checks for leaks and prints the result line.
