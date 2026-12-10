"""A local stand-in for the `aws`, `hcloud` and `doctl` CLIs, for test_deploy_provider_check.py.

    python3 -I fake_cloud.py aws|hcloud|doctl <the CLI's own arguments>

It implements only the subcommands scripts/deploy-provider-check.sh runs, and answers with the
JSON shapes the real CLIs print. It never touches the network.

Environment:
    FAKE_CLOUD_STATE_DIR  required. Holds state.json (every resource, by provider and kind, plus
                          `created`: one entry per resource ever created, with its tags) and
                          calls.jsonl (one line per call: {"prog": ..., "argv": [...]}).
    FAKE_CLOUD_FAIL       comma-separated command keys that fail (exit 1). A key is the
                          subcommand words: "ec2 run-instances", "server create",
                          "compute droplet create". The failure message quotes the provider's
                          credential variable, so a test can prove the script redacts it.
    FAKE_CLOUD_KEEP       comma-separated delete command keys that report success but keep
                          the resource ("server delete", "ec2 terminate-instances").
    FAKE_CLOUD_LOSE       comma-separated command keys that do their work and then fail, as a
                          create whose answer is lost on the network does.
    FAKE_CLOUD_BLOCK      comma-separated command keys that do their work, write the file
                          `blocked` in the state directory, then wait (up to 120 s) to be
                          interrupted, dying of SIGINT without answering.

Instances are created pending (initializing, new) and are running (active) from the second look
on; their public IPv4 is 127.0.0.1.
"""

from __future__ import annotations

import json
import os
import signal
import sys
import time
import uuid
from pathlib import Path

PUBLIC_IP = "127.0.0.1"
CRED_VAR = {"aws": "AWS_SECRET_ACCESS_KEY", "hcloud": "HCLOUD_TOKEN", "doctl": "DIGITALOCEAN_ACCESS_TOKEN"}
BOOLEAN_FLAGS = {"--force"}
KEY_WORDS = {"aws": 2, "hcloud": 2, "doctl": 3}


class CliError(Exception):
    def __init__(self, message: str, code: int = 1):
        super().__init__(message)
        self.code = code


def state_dir() -> Path:
    d = os.environ.get("FAKE_CLOUD_STATE_DIR")
    if not d:
        print("fake_cloud: FAKE_CLOUD_STATE_DIR is not set", file=sys.stderr)
        sys.exit(97)
    return Path(d)


def load() -> dict:
    p = state_dir() / "state.json"
    if p.exists():
        return json.loads(p.read_text())
    return {}


def save(state: dict) -> None:
    p = state_dir() / "state.json"
    tmp = p.with_suffix(".tmp")
    tmp.write_text(json.dumps(state, indent=1, sort_keys=True))
    tmp.replace(p)


def parse(args: list[str]) -> tuple[list[str], dict[str, str]]:
    pos, flags = [], {}
    i = 0
    while i < len(args):
        a = args[i]
        if a.startswith("-"):
            if a in BOOLEAN_FLAGS:
                flags[a] = "true"
                i += 1
                continue
            if i + 1 >= len(args):
                raise CliError(f"flag needs an argument: {a}", 2)
            flags[a] = args[i + 1]
            i += 2
        else:
            pos.append(a)
            i += 1
    return pos, flags


def env_list(name: str) -> set[str]:
    return {s.strip() for s in os.environ.get(name, "").split(",") if s.strip()}


class Cloud:
    def __init__(self, prog: str, state: dict):
        self.prog = prog
        self.state = state
        self.p = state.setdefault(prog, {})
        state.setdefault("created", [])
        state.setdefault("next", 1000)

    def new_id(self) -> int:
        self.state["next"] += 1
        return self.state["next"]

    def table(self, kind: str) -> dict:
        return self.p.setdefault(kind, {})

    def record_created(self, kind: str, rid, name: str, tags: dict) -> None:
        self.state["created"].append(
            {"prog": self.prog, "kind": kind, "id": str(rid), "name": name, "tags": tags}
        )

    def need(self, flags: dict, name: str) -> str:
        if name not in flags:
            raise CliError(f"required flag {name} not set", 2)
        return flags[name]


# --- aws --------------------------------------------------------------------------------------


def aws_tags_for(spec_json: str | None, rtype: str) -> list[dict]:
    if not spec_json:
        return []
    for spec in json.loads(spec_json):
        if spec.get("ResourceType") == rtype:
            return spec.get("Tags", [])
    return []


def tag_dict(tags: list[dict]) -> dict:
    return {t["Key"]: t["Value"] for t in tags}


def run_aws(c: Cloud, pos: list[str], flags: dict) -> object:
    if "--region" not in flags:
        raise CliError("You must specify a region.", 253)
    if flags.get("--output") != "json":
        raise CliError("the script must ask for --output json", 2)
    key = " ".join(pos[:2])
    specs = flags.get("--tag-specifications")
    if key == "ssm get-parameter":
        name = c.need(flags, "--name")
        return {"Parameter": {"Name": name, "Type": "String", "Value": "ami-0fakeubuntu2404", "Version": 1}}
    if key == "ec2 describe-vpcs":
        return {"Vpcs": [{"VpcId": "vpc-0default", "IsDefault": True, "CidrBlock": "172.31.0.0/16"}]}
    if key == "ec2 import-key-pair":
        name = c.need(flags, "--key-name")
        material = c.need(flags, "--public-key-material")
        if not material.startswith("fileb://") or not Path(material[len("fileb://"):]).is_file():
            raise CliError(f"Error parsing parameter '--public-key-material': {material}", 255)
        rid = f"key-{c.new_id():017x}"
        tags = aws_tags_for(specs, "key-pair")
        c.table("key-pair")[rid] = {"KeyPairId": rid, "KeyName": name, "Tags": tags, "KeyType": "ed25519"}
        c.record_created("key-pair", rid, name, tag_dict(tags))
        return {"KeyFingerprint": "fake", "KeyName": name, "KeyPairId": rid, "Tags": tags}
    if key == "ec2 create-security-group":
        name = c.need(flags, "--group-name")
        c.need(flags, "--description")
        vpc = c.need(flags, "--vpc-id")
        rid = f"sg-{c.new_id():017x}"
        tags = aws_tags_for(specs, "security-group")
        c.table("security-group")[rid] = {"GroupId": rid, "GroupName": name, "VpcId": vpc, "Tags": tags, "IpPermissions": []}
        c.record_created("security-group", rid, name, tag_dict(tags))
        return {"GroupId": rid, "Tags": tags}
    if key == "ec2 authorize-security-group-ingress":
        gid = c.need(flags, "--group-id")
        group = c.table("security-group").get(gid)
        if group is None:
            raise CliError(f"An error occurred (InvalidGroup.NotFound): The security group '{gid}' does not exist", 254)
        perms = json.loads(c.need(flags, "--ip-permissions"))
        group["IpPermissions"].extend(perms)
        return {"Return": True, "SecurityGroupRules": []}
    if key == "ec2 run-instances":
        for f in ("--image-id", "--instance-type", "--key-name", "--network-interfaces"):
            c.need(flags, f)
        if flags.get("--count") != "1":
            raise CliError("the script must start exactly one instance", 2)
        nics = json.loads(flags["--network-interfaces"])
        groups = nics[0].get("Groups", [])
        if any(g not in c.table("security-group") for g in groups):
            raise CliError("An error occurred (InvalidGroup.NotFound)", 254)
        iid = f"i-{c.new_id():017x}"
        vid = f"vol-{c.new_id():017x}"
        eni = f"eni-{c.new_id():017x}"
        itags = aws_tags_for(specs, "instance")
        vtags = aws_tags_for(specs, "volume")
        ntags = aws_tags_for(specs, "network-interface")
        name = tag_dict(itags).get("Name", "")
        c.table("instance")[iid] = {
            "InstanceId": iid, "State": {"Name": "pending"}, "Tags": itags,
            "InstanceType": flags["--instance-type"], "ImageId": flags["--image-id"],
            "KeyName": flags["--key-name"], "SecurityGroups": [{"GroupId": g} for g in groups],
            "VolumeId": vid, "NetworkInterfaceId": eni,
        }
        c.table("volume")[vid] = {"VolumeId": vid, "Tags": vtags, "Attachments": [{"InstanceId": iid}]}
        c.table("network-interface")[eni] = {"NetworkInterfaceId": eni, "TagSet": ntags, "Attachment": {"InstanceId": iid}}
        c.record_created("instance", iid, name, tag_dict(itags))
        c.record_created("volume", vid, "", tag_dict(vtags))
        c.record_created("network-interface", eni, "", tag_dict(ntags))
        return {"Instances": [{"InstanceId": iid, "State": {"Name": "pending"}, "Tags": itags}]}
    if key == "ec2 describe-instances":
        wanted = flags.get("--instance-ids")
        out = []
        for iid, inst in c.table("instance").items():
            if wanted and iid != wanted:
                continue
            state = inst["State"]["Name"]
            view = dict(inst)
            view["State"] = {"Name": state}
            if state in ("running", "shutting-down"):
                view["PublicIpAddress"] = PUBLIC_IP
            out.append(view)
            # The next look sees the next state.
            if state == "pending":
                inst["State"]["Name"] = "running"
            elif state == "shutting-down":
                inst["State"]["Name"] = "terminated"
        if wanted and not out:
            raise CliError(f"An error occurred (InvalidInstanceID.NotFound): The instance ID '{wanted}' does not exist", 254)
        return {"Reservations": [{"Instances": out}] if out else []}
    if key == "ec2 terminate-instances":
        iid = c.need(flags, "--instance-ids")
        inst = c.table("instance").get(iid)
        if inst is None:
            raise CliError("An error occurred (InvalidInstanceID.NotFound)", 254)
        if "ec2 terminate-instances" not in env_list("FAKE_CLOUD_KEEP"):
            if inst["State"]["Name"] != "terminated":
                inst["State"]["Name"] = "shutting-down"
            c.table("volume").pop(inst["VolumeId"], None)
            c.table("network-interface").pop(inst["NetworkInterfaceId"], None)
        return {"TerminatingInstances": [{"InstanceId": iid, "CurrentState": {"Name": "shutting-down"}}]}
    if key == "ec2 delete-security-group":
        gid = c.need(flags, "--group-id")
        if gid not in c.table("security-group"):
            raise CliError(f"An error occurred (InvalidGroup.NotFound): The security group '{gid}' does not exist", 254)
        live = [i for i in c.table("instance").values()
                if i["State"]["Name"] != "terminated" and any(g["GroupId"] == gid for g in i["SecurityGroups"])]
        if live:
            raise CliError("An error occurred (DependencyViolation): resource has a dependent object", 254)
        if key not in env_list("FAKE_CLOUD_KEEP"):
            del c.table("security-group")[gid]
        return {"Return": True, "GroupId": gid}
    if key == "ec2 delete-key-pair":
        kid = c.need(flags, "--key-pair-id")
        if key not in env_list("FAKE_CLOUD_KEEP"):
            c.table("key-pair").pop(kid, None)
        return {"Return": True, "KeyPairId": kid}
    listing = {
        "ec2 describe-key-pairs": ("KeyPairs", "key-pair"),
        "ec2 describe-security-groups": ("SecurityGroups", "security-group"),
        "ec2 describe-addresses": ("Addresses", "elastic-ip"),
        "ec2 describe-network-interfaces": ("NetworkInterfaces", "network-interface"),
        "ec2 describe-volumes": ("Volumes", "volume"),
    }
    if key in listing:
        field, kind = listing[key]
        return {field: list(c.table(kind).values())}
    raise CliError(f"fake aws does not implement: {key}", 2)


# --- hcloud -----------------------------------------------------------------------------------


def labels_from(flags_list: list[tuple[str, str]]) -> dict:
    out = {}
    for f, v in flags_list:
        if f == "--label":
            k, _, val = v.partition("=")
            out[k] = val
    return out


def find(table: dict, ref: str) -> tuple[str, dict] | None:
    for rid, r in table.items():
        if rid == ref or r.get("name") == ref:
            return rid, r
    return None


def run_hcloud(c: Cloud, pos: list[str], flags: dict, raw: list[str]) -> object | str:
    kind, verb = (pos + ["", ""])[:2]
    key = f"{kind} {verb}"
    pairs = list(zip(raw, raw[1:]))
    labels = labels_from(pairs)
    as_json = flags.get("-o") == "json" or flags.get("--output") == "json"
    if kind not in ("ssh-key", "firewall", "server", "primary-ip", "volume"):
        raise CliError(f"fake hcloud does not implement: {key}", 2)
    table = c.table(kind)
    if verb == "list":
        if not as_json:
            raise CliError("the script must ask for -o json", 2)
        return [dict(r, id=int(rid)) for rid, r in table.items()]
    if verb == "describe":
        hit = find(table, pos[2])
        if hit is None:
            raise CliError(f"hcloud: {kind} not found: {pos[2]}", 1)
        rid, r = hit
        view = dict(r, id=int(rid))
        if kind == "server" and r.get("status") == "initializing":
            r["status"] = "running"  # the next look sees it running
        return view
    if verb == "delete":
        hit = find(table, pos[2])
        if hit is None:
            raise CliError(f"hcloud: {kind} not found: {pos[2]}", 1)
        rid, r = hit
        if key not in env_list("FAKE_CLOUD_KEEP"):
            del table[rid]
            if kind == "server":
                ips = c.table("primary-ip")
                for ip_id in [i for i, ip in ips.items()
                              if ip.get("assignee_id") == int(rid) and ip.get("auto_delete")]:
                    del ips[ip_id]
        return f"{kind} {rid} deleted"
    if verb == "create":
        name = c.need(flags, "--name")
        if find(table, name):
            raise CliError("hcloud: name is already used (uniqueness_error)", 1)
        rid = str(c.new_id())
        r = {"name": name, "labels": labels}
        if kind == "ssh-key":
            if not Path(c.need(flags, "--public-key-from-file")).is_file():
                raise CliError("hcloud: public key file not found", 1)
        elif kind == "firewall":
            r["rules"] = []
            r["applied_to"] = []
        elif kind == "server":
            for f in ("--type", "--image", "--location", "--ssh-key", "--firewall"):
                c.need(flags, f)
            if find(c.table("ssh-key"), flags["--ssh-key"]) is None:
                raise CliError("hcloud: SSH key not found", 1)
            fw = find(c.table("firewall"), flags["--firewall"])
            if fw is None:
                raise CliError("hcloud: firewall not found", 1)
            ip_id = str(c.new_id())
            c.table("primary-ip")[ip_id] = {
                "name": f"primary_ip-{ip_id}", "labels": {}, "ip": PUBLIC_IP, "type": "ipv4",
                "assignee_id": int(rid), "assignee_type": "server", "auto_delete": True,
            }
            r.update(status="initializing", server_type={"name": flags["--type"]},
                     image={"name": flags["--image"]}, location={"name": flags["--location"]},
                     public_net={"ipv4": {"id": int(ip_id), "ip": PUBLIC_IP}})
            fw[1]["applied_to"].append({"type": "server", "server": {"id": int(rid)}})
        table[rid] = r
        c.record_created(kind, rid, name, labels)
        return f"{kind} {rid} created"
    if kind == "firewall" and verb == "add-rule":
        hit = find(table, pos[2])
        if hit is None:
            raise CliError("hcloud: firewall not found", 1)
        hit[1]["rules"].append({
            "direction": c.need(flags, "--direction"), "protocol": c.need(flags, "--protocol"),
            "port": c.need(flags, "--port"), "source_ips": [c.need(flags, "--source-ips")],
        })
        return f"Firewall Rules for Firewall {hit[0]} updated"
    raise CliError(f"fake hcloud does not implement: {key}", 2)


# --- doctl ------------------------------------------------------------------------------------


def run_doctl(c: Cloud, pos: list[str], flags: dict) -> object | str:
    if pos[:1] != ["compute"]:
        raise CliError(f"fake doctl does not implement: {' '.join(pos)}", 2)
    kind, verb = (pos[1:] + ["", ""])[:2]
    key = f"compute {kind} {verb}"
    if flags.get("--output") != "json" and verb not in ("delete",):
        raise CliError("the script must ask for --output json", 2)
    keep = key in env_list("FAKE_CLOUD_KEEP")
    if kind == "tag":
        table = c.table("tag")
        if verb == "create":
            name = pos[3]
            table[name] = {"name": name, "resources": {"count": 0}}
            c.record_created("tag", name, name, {})
            return [table[name]]
        if verb == "list":
            return list(table.values())
        if verb == "delete":
            if pos[3] not in table:
                raise CliError("Error: tag not found (404)", 1)
            if not keep:
                del table[pos[3]]
            return ""
    if kind not in ("ssh-key", "droplet", "firewall", "reserved-ip", "volume"):
        raise CliError(f"fake doctl does not implement: {key}", 2)
    table = c.table(kind)
    if verb == "list":
        return [dict(r) for r in table.values()]
    if verb == "delete":
        rid = pos[3]
        if flags.get("--force") != "true":
            raise CliError("the script must pass --force", 2)
        if rid not in table:
            raise CliError(f"Error: DELETE {kind} {rid}: 404 not found", 1)
        if not keep:
            del table[rid]
            if kind == "droplet":
                for fw in c.table("firewall").values():
                    fw["droplet_ids"] = [d for d in fw["droplet_ids"] if str(d) != rid]
        return ""
    if kind == "ssh-key" and verb == "import":
        name = pos[3]
        if not Path(c.need(flags, "--public-key-file")).is_file():
            raise CliError("Error: public key file not found", 1)
        rid = str(c.new_id())
        table[rid] = {"id": int(rid), "name": name, "fingerprint": f"fa:ke:{rid}"}
        c.record_created("ssh-key", rid, name, {})
        return [table[rid]]
    if kind == "droplet" and verb == "create":
        name = pos[3]
        for f in ("--region", "--size", "--image", "--ssh-keys"):
            c.need(flags, f)
        if flags["--ssh-keys"] not in c.table("ssh-key"):
            raise CliError("Error: ssh key not found", 1)
        tags = [t for t in flags.get("--tag-names", "").split(",") if t]
        missing = [t for t in tags if t not in c.table("tag")]
        for t in missing:
            c.table("tag")[t] = {"name": t, "resources": {"count": 0}}
        rid = str(c.new_id())
        table[rid] = {"id": int(rid), "name": name, "status": "new", "tags": tags,
                      "region": {"slug": flags["--region"]}, "size_slug": flags["--size"],
                      "image": {"slug": flags["--image"]}, "networks": {"v4": []}}
        c.record_created("droplet", rid, name, {"tags": tags})
        return [table[rid]]
    if kind == "droplet" and verb == "get":
        rid = pos[3]
        if rid not in table:
            raise CliError("Error: droplet not found (404)", 1)
        d = table[rid]
        view = json.loads(json.dumps(d))
        if d["status"] == "new":
            d["status"] = "active"
            d["networks"] = {"v4": [{"ip_address": "10.10.0.5", "type": "private"},
                                    {"ip_address": PUBLIC_IP, "type": "public"}]}
        return [view]
    if kind == "firewall" and verb == "create":
        name = c.need(flags, "--name")
        c.need(flags, "--inbound-rules")
        droplets = [d for d in flags.get("--droplet-ids", "").split(",") if d]
        if any(d not in c.table("droplet") for d in droplets):
            raise CliError("Error: droplet not found", 1)
        rid = str(uuid.uuid4())
        table[rid] = {"id": rid, "name": name, "status": "succeeded",
                      "inbound_rules": flags["--inbound-rules"],
                      "outbound_rules": flags.get("--outbound-rules", ""),
                      "droplet_ids": [int(d) for d in droplets], "tags": []}
        c.record_created("firewall", rid, name, {})
        return [table[rid]]
    raise CliError(f"fake doctl does not implement: {key}", 2)


def main() -> int:
    prog, args = sys.argv[1], sys.argv[2:]
    with open(state_dir() / "calls.jsonl", "a") as log:
        log.write(json.dumps({"prog": prog, "argv": args}) + "\n")
    try:
        pos, flags = parse(args)
        key = " ".join(pos[: KEY_WORDS[prog]])
        if key in env_list("FAKE_CLOUD_FAIL"):
            cred = os.environ.get(CRED_VAR[prog], "")
            raise CliError(f"fake {prog}: {key} failed on request (credential in use: {cred})", 1)
        state = load()
        cloud = Cloud(prog, state)
        if prog == "aws":
            out = run_aws(cloud, pos, flags)
        elif prog == "hcloud":
            out = run_hcloud(cloud, pos, flags, args)
        else:
            out = run_doctl(cloud, pos, flags)
        save(state)
        if key in env_list("FAKE_CLOUD_LOSE"):
            raise CliError(f"fake {prog}: {key}: connection reset before the answer", 1)
        if key in env_list("FAKE_CLOUD_BLOCK"):
            signal.signal(signal.SIGINT, signal.SIG_DFL)
            (state_dir() / "blocked").write_text(key)
            time.sleep(120)
            raise CliError(f"fake {prog}: {key} was never interrupted", 1)
    except CliError as e:
        print(str(e), file=sys.stderr)
        return e.code
    if isinstance(out, str):
        if out:
            print(out)
    else:
        print(json.dumps(out, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
