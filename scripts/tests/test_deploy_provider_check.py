"""Tests for scripts/deploy-provider-check.sh.

    python3 -I -m unittest discover -s scripts/tests -p 'test_deploy_provider_check*.py' -v

The script drives real cloud CLIs; here every one of them is a local fake. Each test writes
wrapper executables for `aws`, `hcloud`, `doctl`, `mur`, `ssh` and `ssh-keygen` into a scratch bin
directory first on PATH, runs with a scratch HOME and fake credential values, and asserts before
every run that each CLI name resolves to its fake: if that cannot be ensured the test fails
rather than runs. The fakes live in fixtures/deploy-provider-check/ (their docstrings list what
they implement and their fault switches). A thread in the test stands in for the capsule's door
on 127.0.0.1; nothing here reaches any other address.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIXTURES = HERE / "fixtures" / "deploy-provider-check"
SCRIPT = HERE.parent / "deploy-provider-check.sh"

CLIS = ("aws", "hcloud", "doctl")
WRAPPED = CLIS + ("mur", "ssh", "ssh-keygen")
FAKE_CREDS = {
    "AWS_ACCESS_KEY_ID": "AKIAFAKE0000FAKE0000",
    "AWS_SECRET_ACCESS_KEY": "fake-aws-secret-value-0123456789",
    "HCLOUD_TOKEN": "fake-hcloud-token-value-0123456789",
    "DIGITALOCEAN_ACCESS_TOKEN": "fake-do-token-value-0123456789",
}
PROVIDER_CLI = {"aws": "aws", "hetzner": "hcloud", "digitalocean": "doctl"}
REGION = {"aws": "us-east-1", "hetzner": "fsn1", "digitalocean": "fra1"}
DEFAULT_USER = {"aws": "ubuntu", "hetzner": "root", "digitalocean": "root"}
# The kinds the script creates itself, and so deletes and prints; the rest (an AWS instance's
# volume and network interface) go with their instance.
LEDGER_KINDS = {
    "aws": {"key-pair", "security-group", "instance"},
    "hetzner": {"ssh-key", "firewall", "server"},
    "digitalocean": {"tag", "ssh-key", "droplet", "firewall"},
}
LEAK_KINDS = {
    "aws": ["instance", "key-pair", "security-group", "elastic-ip", "network-interface", "volume"],
    "hetzner": ["server", "ssh-key", "firewall", "primary-ip", "volume"],
    "digitalocean": ["droplet", "ssh-key", "firewall", "reserved-ip", "volume"],
}
# Kinds that cannot carry a tag or label: the run id is in their name.
NAME_ONLY = {("digitalocean", "ssh-key"), ("digitalocean", "firewall"), ("digitalocean", "tag")}
RUN_TIMEOUT = 120
EARLIER_RUN = "mpc-20260101T000000-abcdef"


def wait_for(condition, what: str, deadline_secs: float = 60.0) -> None:
    deadline = time.monotonic() + deadline_secs
    while not condition():
        if time.monotonic() > deadline:
            raise AssertionError(f"timed out waiting for {what}")
        time.sleep(0.05)


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Door:
    """The capsule's A2A door: 200 for the agent card, a task in `state` for SendMessage.
    mode "down" starts no listener at all."""

    def __init__(self, mode: str = "ok"):
        self.requests: list[dict] = []
        self.server = None
        if mode == "down":
            self.port = free_port()
            return
        state = "TASK_STATE_FAILED" if mode == "task_failed" else "TASK_STATE_COMPLETED"
        door = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _send(self, code: int, body: dict) -> None:
                data = json.dumps(body).encode()
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self):
                door.requests.append({"method": "GET", "path": self.path, "headers": dict(self.headers)})
                if self.path == "/.well-known/agent-card.json":
                    self._send(200, {"name": "fake", "url": f"http://127.0.0.1:{door.port}"})
                else:
                    self._send(404, {})

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
                door.requests.append({"method": "POST", "path": self.path, "headers": dict(self.headers), "body": body})
                self._send(200, {"jsonrpc": "2.0", "id": body.get("id"), "result": {"task": {
                    "id": "task-1", "status": {"state": state},
                    "artifacts": [{"parts": [{"text": "Pong"}]}]}}})

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self) -> None:
        if self.server:
            self.server.shutdown()
            self.server.server_close()


class Harness:
    def __init__(self, tc: unittest.TestCase):
        self.tc = tc
        self.tmp = Path(tempfile.mkdtemp(prefix="dpc-test-"))
        tc.addCleanup(shutil.rmtree, self.tmp, True)
        self.bin = self.tmp / "bin"
        self.state = self.tmp / "cloud"
        self.mur_dir = self.tmp / "mur"
        self.home = self.tmp / "home"
        self.tmpdir = self.tmp / "tmp"
        self.project = self.tmp / "project"
        for d in (self.bin, self.state, self.mur_dir, self.home, self.tmpdir, self.project):
            d.mkdir()
        (self.project / "murmur.yaml").write_text("name: fake-capsule\n")
        py = sys.executable
        for cli in CLIS:
            self.write_bin(cli, f'exec "{py}" -I "{FIXTURES / "fake_cloud.py"}" {cli} "$@"')
        self.write_bin("mur", f'exec "{py}" -I "{FIXTURES / "fake_mur.py"}" "$@"')
        self.write_bin("python3", f'exec "{py}" "$@"')
        self.write_bin("ssh", "exit 0")
        self.write_bin("ssh-keygen", (
            'f=""\n'
            'while [ $# -gt 0 ]; do case "$1" in -f) f="$2"; shift 2 ;; *) shift ;; esac; done\n'
            '[ -n "$f" ] || exit 1\n'
            "printf 'placeholder private key\\n' >\"$f\"\n"
            "printf 'ssh-ed25519 AAAAplaceholder murmur-check\\n' >\"$f.pub\""
        ))
        self.path = f"{self.bin}{os.pathsep}/usr/bin{os.pathsep}/bin"
        self.door: Door | None = None

    def write_bin(self, name: str, body: str) -> None:
        p = self.bin / name
        p.write_text(f"#!/bin/sh\n{body}\n")
        p.chmod(0o755)

    def start_door(self, mode: str = "ok") -> Door:
        self.door = Door(mode)
        self.tc.addCleanup(self.door.close)
        return self.door

    def env(self, provider: str, drop=(), **extra) -> dict:
        env = {
            "PATH": self.path, "HOME": str(self.home), "TMPDIR": str(self.tmpdir), "LC_ALL": "C",
            "FAKE_CLOUD_STATE_DIR": str(self.state), "FAKE_MUR_DIR": str(self.mur_dir),
            "MURMUR_CHECK_POLL_SECS": "0",
        }
        wanted = {"aws": ("AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"), "hetzner": ("HCLOUD_TOKEN",),
                  "digitalocean": ("DIGITALOCEAN_ACCESS_TOKEN",)}.get(provider, ())
        for name in wanted:
            if name not in drop:
                env[name] = FAKE_CREDS[name]
        env.update(extra)
        return env

    def guard(self, env: dict) -> None:
        """Refuse to run unless every cloud CLI is a fake, HOME is scratch and credentials fake."""
        for name in WRAPPED:
            found = shutil.which(name, path=env["PATH"])
            if found is not None:
                self.tc.assertEqual(Path(found), self.bin / name, f"{name} resolves outside the fakes")
        self.tc.assertEqual(env["HOME"], str(self.home))
        self.tc.assertNotEqual(Path(env["HOME"]).resolve(), Path.home().resolve())
        for name, value in env.items():
            if name in FAKE_CREDS or name.startswith(("AWS_", "HCLOUD_", "DIGITALOCEAN_")):
                self.tc.assertEqual(value, FAKE_CREDS.get(name), f"{name} is not a fake credential")

    def args(self, provider: str, *more: str) -> list[str]:
        port = self.door.port if self.door else free_port()
        return ["--provider", provider, "--region", REGION[provider], "--confirm",
                "--port", str(port), "--allow-cidr", "203.0.113.7/32", "--stay-up-secs", "0", *more]

    def command(self, args: list[str]) -> list[str]:
        return [shutil.which("bash") or "/bin/bash", str(SCRIPT), *args]

    def run(self, args: list[str], env: dict) -> subprocess.CompletedProcess:
        self.guard(env)
        proc = subprocess.run(self.command(args), cwd=self.project, env=env, capture_output=True,
                              text=True, timeout=RUN_TIMEOUT)
        self.assert_no_credentials(proc.stdout + proc.stderr)
        return proc

    def assert_no_credentials(self, text: str) -> None:
        for name, value in FAKE_CREDS.items():
            self.tc.assertNotIn(value, text, f"the script printed {name}")

    # --- what the fakes recorded ---

    def cloud_calls(self) -> list[dict]:
        p = self.state / "calls.jsonl"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []

    def mur_calls(self) -> list[list[str]]:
        p = self.mur_dir / "calls.jsonl"
        return [json.loads(line)["argv"] for line in p.read_text().splitlines()] if p.exists() else []

    def cloud_state(self) -> dict:
        p = self.state / "state.json"
        return json.loads(p.read_text()) if p.exists() else {}

    def seed(self, state: dict) -> None:
        (self.state / "state.json").write_text(json.dumps(state))


def result_of(stdout: str) -> dict:
    lines = stdout.rstrip("\n").splitlines()
    last = lines[-1] if lines else ""
    fields = dict(f.split("=", 1) for f in last.split() if "=" in f)
    if "result" not in fields:
        raise AssertionError(f"the last stdout line is not a result line: {last!r}")
    return fields


def run_id_of(stdout: str) -> str:
    m = re.search(r"^run=(mpc-\d{8}T\d{6}-[0-9a-f]{6}) ", stdout, re.M)
    if not m:
        raise AssertionError(f"no run id in:\n{stdout}")
    return m.group(1)


class DeployProviderCheckTest(unittest.TestCase):
    maxDiff = None

    def assert_torn_down(self, h: Harness, provider: str, stdout: str, keep: set[str] = frozenset()) -> list[dict]:
        """Every resource the run created is gone from the fake cloud, and each one the script
        created itself has exactly one `deleted` line. Returns the created entries."""
        prog = PROVIDER_CLI[provider]
        state = h.cloud_state()
        created = [c for c in state.get("created", []) if c["prog"] == prog]
        for c in created:
            if c["id"] in keep:
                continue
            live = state.get(prog, {}).get(c["kind"], {}).get(c["id"])
            if c["kind"] == "instance" and live is not None:
                self.assertEqual(live["State"]["Name"], "terminated", c)
            else:
                self.assertIsNone(live, f"{c['kind']} {c['id']} is still in the fake {prog}")
            if c["kind"] in LEDGER_KINDS[provider]:
                n = len(re.findall(rf"^deleted {provider} {c['kind']} {re.escape(c['id'])}$", stdout, re.M))
                self.assertEqual(n, 1, f"`deleted {provider} {c['kind']} {c['id']}` lines:\n{stdout}")
        return created

    def test_s1_refuses_before_any_provider_call(self):
        rows = [
            # (label, provider arg, harness tweak, env changes, extra args, needle in stderr)
            ("aws without credentials, a default profile in ~/.aws", "aws",
             "aws_profile_file", {"drop": ("AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY")}, (), "AWS_ACCESS_KEY_ID"),
            ("aws with a key id but no secret", "aws", None, {"drop": ("AWS_SECRET_ACCESS_KEY",)}, (),
             "AWS_SECRET_ACCESS_KEY"),
            ("hetzner without HCLOUD_TOKEN", "hetzner", None, {"drop": ("HCLOUD_TOKEN",)}, (), "HCLOUD_TOKEN"),
            ("digitalocean without DIGITALOCEAN_ACCESS_TOKEN", "digitalocean", None,
             {"drop": ("DIGITALOCEAN_ACCESS_TOKEN",)}, (), "DIGITALOCEAN_ACCESS_TOKEN"),
            ("no --confirm", "hetzner", "no_confirm", {}, (), "--confirm"),
            ("no --region", "aws", "no_region", {}, (), "--region"),
            ("unknown provider", "gcp", None, {}, (), "'gcp'"),
            ("missing manifest", "aws", None, {}, ("--manifest", "absent.yaml"), "absent.yaml"),
            ("mur without deploy", "digitalocean", None, {"FAKE_MUR_NO_DEPLOY": "1"}, (), "install the newest mur"),
            ("provider CLI not on PATH", "hetzner", "no_hcloud", {}, (), "hcloud"),
        ]
        for label, provider, tweak, env_change, extra, needle in rows:
            with self.subTest(label):
                h = Harness(self)
                env_change = dict(env_change)
                drop = env_change.pop("drop", ())
                env = h.env(provider, drop=drop, **env_change)
                args = h.args(provider if provider in REGION else "aws", *extra)
                args[1] = provider
                if tweak == "aws_profile_file":
                    (h.home / ".aws").mkdir()
                    (h.home / ".aws" / "credentials").write_text(
                        "[default]\naws_access_key_id = AKIADEFAULT\naws_secret_access_key = default\n")
                elif tweak == "no_confirm":
                    args.remove("--confirm")
                elif tweak == "no_region":
                    i = args.index("--region")
                    del args[i:i + 2]
                elif tweak == "no_hcloud":
                    (h.bin / "hcloud").unlink()
                    self.assertIsNone(shutil.which("hcloud", path=env["PATH"]), "a real hcloud is on PATH")
                proc = h.run(args, env)
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertIn(needle, proc.stderr)
                self.assertEqual(h.cloud_calls(), [], "a provider CLI was invoked")
                self.assertFalse([c for c in h.mur_calls() if c[:2] == ["deploy", "run"]])
                if tweak == "no_confirm":
                    for word in ("cx23", "ubuntu-24.04", "fsn1", "billed", "server", "firewall", "SSH key"):
                        self.assertIn(word, proc.stdout)

    def test_s2_happy_path_per_provider(self):
        for provider in ("aws", "hetzner", "digitalocean"):
            with self.subTest(provider):
                h = Harness(self)
                door = h.start_door("ok")
                proc = h.run(h.args(provider), h.env(provider))
                out = proc.stdout
                self.assertEqual(proc.returncode, 0, out + proc.stderr)
                res = result_of(out)
                self.assertEqual((res["result"], res["leaks"]), ("PASS", "0"), out)
                for step in ("provision", "deploy", "stays_up", "task", "destroy", "teardown"):
                    self.assertEqual(res[step], "ok", step)
                run = run_id_of(out)
                self.assertEqual(res["run"], run)

                created = self.assert_torn_down(h, provider, out)
                self.assertEqual({c["kind"] for c in created} & LEDGER_KINDS[provider], LEDGER_KINDS[provider])
                for c in created:
                    if (provider, c["kind"]) in NAME_ONLY:
                        self.assertIn(run, c["name"], c)
                    elif provider == "digitalocean":
                        self.assertIn(f"murmur-check:{run}", c["tags"]["tags"], c)
                    else:
                        self.assertEqual(c["tags"].get("murmur-check"), run, c)
                if provider == "aws":
                    self.assertEqual({c["kind"] for c in created},
                                     {"key-pair", "security-group", "instance", "volume", "network-interface"})

                deploys = [c for c in h.mur_calls() if c[:2] == ["deploy", "run"]]
                self.assertEqual(len(deploys), 1)
                d = deploys[0]
                pairs = dict(zip(d, d[1:]))
                self.assertEqual(pairs["--host"], "127.0.0.1")
                self.assertEqual(pairs["--port"], str(door.port))
                self.assertEqual(pairs["--ssh-user"], DEFAULT_USER[provider])
                self.assertEqual(Path(pairs["--ssh-key"]).name, "id_ed25519")
                self.assertIn("--json", d)
                destroys = [c for c in h.mur_calls() if c[:1] == ["destroy"]]
                self.assertEqual(len(destroys), 1)
                self.assertTrue(destroys[0][1].startswith("dep_"))
                self.assertEqual(json.loads((h.mur_dir / "deployments.json").read_text()), {},
                                 "mur destroy was not given the id deploy printed")

                posts = [r for r in door.requests if r["method"] == "POST"]
                self.assertEqual(len(posts), 1)
                self.assertEqual(posts[0]["headers"].get("A2A-Version"), "1.0")
                self.assertEqual(posts[0]["body"]["method"], "SendMessage")
                for kind in LEAK_KINDS[provider]:
                    self.assertRegex(out, rf"(?m)^leak check: {kind} 0$")

    def test_s3_failed_step_still_tears_down(self):
        before_instance = {"key-pair", "security-group"}
        everything = before_instance | {"instance", "volume", "network-interface"}
        rows = [
            # (label, failed step, door mode, env, resources created, destroy expected)
            ("the instance is refused", "provision", "ok",
             {"FAKE_CLOUD_FAIL": "ec2 run-instances"}, before_instance, False),
            ("the instance starts but its answer is lost", "provision", "ok",
             {"FAKE_CLOUD_LOSE": "ec2 run-instances"}, everything, False),
            ("deploy fails", "deploy", "ok", {"FAKE_MUR_FAIL_DEPLOY": "1"}, everything, False),
            ("the capsule is gone at the stay-up check", "stays_up", "down", {}, everything, True),
            ("the task fails", "task", "task_failed", {}, everything, True),
        ]
        for label, step, door_mode, extra, kinds, destroyed in rows:
            with self.subTest(label):
                h = Harness(self)
                h.start_door(door_mode)
                proc = h.run(h.args("aws"), h.env("aws", **extra))
                out = proc.stdout
                self.assertEqual(proc.returncode, 1, out + proc.stderr)
                res = result_of(out)
                self.assertEqual((res["result"], res.get("step"), res["leaks"], res["teardown"]),
                                 ("FAIL", step, "0", "ok"), out)
                self.assertEqual(res[step], "fail")
                created = self.assert_torn_down(h, "aws", out)
                self.assertEqual({c["kind"] for c in created}, kinds)
                if step == "provision":
                    self.assertFalse([c for c in h.mur_calls() if c[:2] == ["deploy", "run"]])
                destroys = [c for c in h.mur_calls() if c[:1] == ["destroy"]]
                self.assertEqual(len(destroys), 1 if destroyed else 0, h.mur_calls())
                if destroyed:
                    self.assertEqual(res["destroy"], "ok")

    def test_s4_leak_detection(self):
        # A server whose delete reports success but stays: it and its primary IPv4 are left.
        h = Harness(self)
        h.start_door("ok")
        proc = h.run(h.args("hetzner"), h.env("hetzner", FAKE_CLOUD_KEEP="server delete",
                                                MURMUR_CHECK_DEADLINE_SECS="1"))
        out = proc.stdout
        self.assertEqual(proc.returncode, 1, out + proc.stderr)
        res = result_of(out)
        server = next(c["id"] for c in h.cloud_state()["created"] if c["kind"] == "server")
        self.assertEqual((res["result"], res["leaks"], res["teardown"]), ("FAIL", "2", "fail"), out)
        self.assertRegex(out, rf"(?m)^could not delete hetzner server {server}: ")
        self.assertRegex(out, rf"(?m)^  left hetzner server {server} ")
        self.assertRegex(out, r"(?m)^leak check: server 1$")
        self.assertRegex(out, r"(?m)^leak check: primary-ip 1$")
        self.assert_torn_down(h, "hetzner", out, keep={server})

        # A firewall an earlier run left: warned about, not deleted, not a leak of this run.
        h = Harness(self)
        h.start_door("ok")
        h.seed({"next": 2000, "created": [], "hcloud": {"firewall": {"555": {
            "name": f"murmur-check-{EARLIER_RUN}", "labels": {"murmur-check": EARLIER_RUN},
            "rules": [], "applied_to": []}}}})
        proc = h.run(h.args("hetzner"), h.env("hetzner"))
        out = proc.stdout
        self.assertEqual(proc.returncode, 0, out + proc.stderr)
        res = result_of(out)
        self.assertEqual((res["result"], res["leaks"]), ("PASS", "0"), out)
        self.assertRegex(out, rf"(?m)^warning: earlier run {EARLIER_RUN} left firewall 555$")
        self.assertIn("555", h.cloud_state()["hcloud"]["firewall"])

    def test_s5_ctrl_c_tears_down(self):
        rows = [
            # (label, provider, where it blocks, the step cut short, output reader dies too)
            ("during deploy", "digitalocean", None, "deploy", False),
            ("during a create the provider has already carried out", "hetzner", "server create",
             "provision", False),
            ("with the output piped to a reader the same Ctrl-C kills", "digitalocean", None,
             "deploy", True),
        ]
        for label, provider, create, step, reader_dies in rows:
            with self.subTest(label):
                h = Harness(self)
                h.start_door("ok")
                if create:
                    marker = h.state / "blocked"
                    env = h.env(provider, FAKE_CLOUD_BLOCK=create)
                else:
                    marker = h.tmp / "deploy-started"
                    env = h.env(provider, FAKE_MUR_BLOCK_DEPLOY=str(marker))
                h.guard(env)
                proc = subprocess.Popen(h.command(h.args(provider)), cwd=h.project, env=env,
                                        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                        start_new_session=True)
                try:
                    wait_for(marker.exists, "the blocked call to start")
                    if reader_dies:
                        proc.stdout.close()
                        proc.stderr.close()
                    os.killpg(proc.pid, signal.SIGINT)  # what a terminal's Ctrl-C does
                    if reader_dies:
                        proc.wait(timeout=RUN_TIMEOUT)
                    else:
                        out, err = proc.communicate(timeout=RUN_TIMEOUT)
                finally:
                    if proc.poll() is None:
                        os.killpg(proc.pid, signal.SIGKILL)
                        proc.wait()
                self.assertNotEqual(proc.returncode, 0)
                self.assertFalse([c for c in h.mur_calls() if c[:1] == ["destroy"]])
                if reader_dies:
                    state = h.cloud_state()
                    left = [c for c in state["created"]
                            if c["id"] in state["doctl"].get(c["kind"], {})]
                    self.assertEqual(left, [], "the teardown died with its output")
                    continue
                h.assert_no_credentials(out + err)
                res = result_of(out)
                self.assertEqual((res["result"], res.get("step"), res[step], res["leaks"]),
                                 ("FAIL", "interrupted", "fail", "0"), out + err)
                created = self.assert_torn_down(h, provider, out)
                self.assertLessEqual(LEDGER_KINDS[provider], {c["kind"] for c in created})


if __name__ == "__main__":
    unittest.main()
