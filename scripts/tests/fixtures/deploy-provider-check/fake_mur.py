"""A local stand-in for `mur`, for test_deploy_provider_check.py.

    python3 -I fake_mur.py <mur arguments>

Answers the three commands scripts/deploy-provider-check.sh runs:
    deploy ls --no-check      exit 0 (FAKE_MUR_NO_DEPLOY=1: the beta refusal `mur` prints when
                              mur-deploy is not enabled, exit 1)
    deploy run ... --json     one line {"deployment_id": "dep_<hex>", "host": ..., "port": ...,
                              "url": "http://<host>:<port>"}, as `mur deploy run --json` prints
    destroy <id> [--ssh-key]  the per-change lines `mur destroy` prints; unknown id exits 1

Environment:
    FAKE_MUR_DIR          required. Holds calls.jsonl (one {"argv": [...]} line per call) and
                          deployments.json (the ids deploy run printed and destroy removed).
    FAKE_MUR_FAIL_DEPLOY  1: deploy run fails (exit 1) after printing an error.
    FAKE_MUR_BLOCK_DEPLOY a path: deploy run writes it, then waits (up to 120 s) to be
                          interrupted, dying of SIGINT as a real process would.
"""

from __future__ import annotations

import json
import os
import secrets
import signal
import sys
import time
from pathlib import Path


def main() -> int:
    d = os.environ.get("FAKE_MUR_DIR")
    if not d:
        print("fake_mur: FAKE_MUR_DIR is not set", file=sys.stderr)
        return 97
    d = Path(d)
    args = sys.argv[1:]
    with open(d / "calls.jsonl", "a") as log:
        log.write(json.dumps({"argv": args}) + "\n")
    store = d / "deployments.json"
    deployments = json.loads(store.read_text()) if store.exists() else {}

    if args[:1] == ["deploy"] and os.environ.get("FAKE_MUR_NO_DEPLOY") == "1":
        print("error: `mur deploy` belongs to the beta feature mur-deploy, which is not enabled\n"
              "  hint: run `mur beta enable mur-deploy` to enable it", file=sys.stderr)
        return 1
    if args[:3] == ["deploy", "ls", "--no-check"]:
        print("No deployments.")
        return 0
    if args[:2] == ["deploy", "run"]:
        flags = dict(zip(args[2::1], args[3::1]))
        host, port = flags.get("--host"), flags.get("--port")
        if not host or not port or "--json" not in args:
            print("fake_mur: deploy run needs --host, --port and --json", file=sys.stderr)
            return 2
        block = os.environ.get("FAKE_MUR_BLOCK_DEPLOY")
        if block:
            signal.signal(signal.SIGINT, signal.SIG_DFL)
            Path(block).write_text("deploying\n")
            deadline = time.monotonic() + 120
            while time.monotonic() < deadline:
                time.sleep(0.05)
            print("fake_mur: never interrupted", file=sys.stderr)
            return 1
        if os.environ.get("FAKE_MUR_FAIL_DEPLOY") == "1":
            print("error[E-DEPLOY-007]: the fake deploy failed on request", file=sys.stderr)
            return 1
        dep = f"dep_{secrets.token_hex(4)}"
        deployments[dep] = {"host": host, "port": int(port)}
        store.write_text(json.dumps(deployments))
        print(json.dumps({"deployment_id": dep, "host": host, "port": int(port),
                          "url": f"http://{host}:{port}"}))
        return 0
    if args[:1] == ["destroy"] and len(args) >= 2:
        dep = args[1]
        if dep not in deployments:
            print(f"error[E-DEPLOY-010]: no deployment {dep}", file=sys.stderr)
            return 1
        host = deployments.pop(dep)["host"]
        store.write_text(json.dumps(deployments))
        print(f"stopped mur-{dep}.service on {host}")
        print(f"removed record {dep}")
        return 0
    print(f"fake_mur: not implemented: {' '.join(args)}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
