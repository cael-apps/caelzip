#!/usr/bin/env python3
"""Read a Forgejo Actions pipeline run result from the API.

Usage:
  python3 -I scripts/ci/pipeline_result.py [<commit, branch, or tag>] [--wait] [--minutes N]

Reads the server and repository from `git config --get remote.origin.url` and the token from
the CLAUDE_FORGEJO_TOKEN environment variable (also checked in HKCU\\Environment on Windows).
Override API/repo for testing via FORGEJO_API (ending in /api/v1) and FORGEJO_REPO (owner/name).
Never prints the token.

Exit codes:
  0  every run for the commit finished green
  1  a run finished and was not green
  2  could not query Forgejo (missing token, unreachable, or refused)
  3  no run yet or still running
"""

from __future__ import annotations

import argparse
import http.client
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request

HASH_RE = re.compile(r"^[0-9a-f]{40}(?:[0-9a-f]{24})?$")
FINISHED = {"success", "failure", "cancelled", "skipped"}
STAMP_RE = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z ?")
ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|[\x00-\x08\x0b-\x1f\x7f]")
PROGRESS_RE = re.compile(r"\s*(?:(?:Compiling|Downloaded) \S+ v\d\S*(?: \(.*\))?|Downloading crates \.\.\.)\s*")
TOKEN_ENV = "CLAUDE_FORGEJO_TOKEN"


def from_remote(url: str) -> tuple[str, str] | None:
    match = re.fullmatch(r"(https?://)(?:[^/@]*@)?(.+)/([^/]+)/([^/]+?)(?:\.git)?/?", url.strip())
    if not match:
        return None
    return f"{match.group(1)}{match.group(2)}/api/v1", f"{match.group(3)}/{match.group(4)}"


def load_settings(env: dict[str, str]) -> tuple[str | None, str | None, str | None, str | None]:
    api = (env.get("FORGEJO_API") or "").strip()
    repo = (env.get("FORGEJO_REPO") or "").strip()
    token = (env.get(TOKEN_ENV) or "").strip()
    if not (api and repo):
        try:
            url = subprocess.check_output(
                ["git", "config", "--get", "remote.origin.url"], text=True, timeout=15
            ).strip()
        except (OSError, subprocess.SubprocessError):
            url = ""
        parsed = from_remote(url)
        if not parsed:
            return None, None, None, "Could not parse http(s) URL from `git config --get remote.origin.url`."
        api, repo = parsed
        if not token and sys.platform == "win32":
            try:
                import winreg

                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment") as key:
                    token = str(winreg.QueryValueEx(key, TOKEN_ENV)[0]).strip()
            except OSError:
                token = ""
    if not token:
        return None, None, None, f"Missing token: set {TOKEN_ENV} in your environment."
    return api.rstrip("/"), repo, token, None


def make_client(api: str, repo: str, token: str):
    def call(path: str, raw: bool = False):
        req = urllib.request.Request(f"{api}/repos/{repo}{path}")
        req.add_header("Authorization", f"token {token}")
        req.add_header("Accept", "*/*" if raw else "application/json")
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                data = resp.read()
                if raw:
                    return resp.status, data.decode("utf-8", "replace")
                return resp.status, (json.loads(data) if data else None)
        except urllib.error.HTTPError as exc:
            return exc.code, exc.read().decode("utf-8", "replace")[:300]
        except urllib.error.URLError as exc:
            return 0, f"could not reach Forgejo: {exc.reason}"
        except (OSError, http.client.HTTPException) as exc:
            return 0, f"connection error: {exc}"

    return call


def resolve_commit(ref: str | None) -> str | None:
    if ref and HASH_RE.fullmatch(ref):
        return ref
    target = ref or "HEAD"
    try:
        sha = subprocess.check_output(
            ["git", "rev-parse", "--verify", "--quiet", f"{target}^{{commit}}"], text=True, timeout=15
        ).strip()
        return sha if HASH_RE.fullmatch(sha) else None
    except (OSError, subprocess.SubprocessError):
        return None


def tail_lines(text: str, limit: int = 30) -> list[str]:
    kept: list[str] = []
    for line in text.splitlines():
        cleaned = ANSI_RE.sub("", STAMP_RE.sub("", line, count=1)).rstrip()
        if not cleaned.strip() or PROGRESS_RE.fullmatch(cleaned):
            continue
        kept.append(cleaned if len(cleaned) <= 300 else cleaned[:300] + " ...")
    return kept[-limit:]


def fetch_runs(call, sha: str) -> tuple[list[dict], str | None]:
    status, out = call(f"/actions/runs?head_sha={sha}&limit=50")
    if status != 200:
        return [], f"Forgejo refused /actions/runs (HTTP {status})."
    runs = [r for r in (out or {}).get("workflow_runs") or [] if r.get("commit_sha", sha) == sha]
    runs.sort(key=lambda r: r.get("index_in_repo") or 0)
    for run in runs:
        jstatus, jobs = call(f"/actions/runs/{run.get('id')}/jobs")
        run["_jobs"] = jobs if jstatus == 200 and isinstance(jobs, list) else []
    return runs, None


def show_failure_tail(call, job: dict, token: str) -> None:
    jstatus, detail = call(f"/actions/jobs/{job.get('id')}")
    step = None
    if jstatus == 200 and isinstance(detail, dict):
        step = next((s for s in detail.get("steps") or [] if s.get("status") == "failure"), None)
    path = f"/actions/jobs/{job.get('id')}/logs" + (f"?step={step.get('number')}" if step else "")
    lstatus, raw = call(path, raw=True)
    step_label = f" step '{step.get('name')}'" if step else ""
    print(f"  FAILED: job '{job.get('name')}'{step_label}")
    if lstatus != 200:
        print(f"    (could not fetch log: HTTP {lstatus})")
        return
    for line in tail_lines(raw):
        safe = line.replace(token, "***") if token else line
        print(f"    | {safe}")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Check Forgejo CI run status for a commit.")
    parser.add_argument("ref", nargs="?", default=None, help="Commit SHA, branch, or tag (default: HEAD)")
    parser.add_argument("--wait", action="store_true", help="Poll until runs complete")
    parser.add_argument("--minutes", type=float, default=30.0, help="Max minutes to wait with --wait")
    args = parser.parse_args(argv)

    api, repo, token, err = load_settings(dict(os.environ))
    if err or not api or not repo or not token:
        print(err or "Missing Forgejo configuration.", file=sys.stderr)
        return 2
    sha = resolve_commit(args.ref)
    if not sha:
        print(f"Could not resolve commit for {args.ref or 'HEAD'!r}.", file=sys.stderr)
        return 2

    call = make_client(api, repo, token)
    deadline = time.monotonic() + max(0.0, args.minutes) * 60.0
    runs: list[dict] = []
    while True:
        runs, ferr = fetch_runs(call, sha)
        if ferr:
            print(ferr.replace(token, "***"), file=sys.stderr)
            return 2
        if runs and all(r.get("status") in FINISHED for r in runs):
            break
        if not args.wait or time.monotonic() >= deadline:
            break
        time.sleep(15)

    if not runs:
        print(f"No Forgejo runs found yet for {sha[:7]}.")
        return 3

    for run in runs:
        print(f"Run {run.get('index_in_repo')} ({run.get('prettyref') or '?'}, {sha[:7]}): {run.get('status')}")
        for job in run.get("_jobs") or []:
            print(f"  {job.get('status', '?'):<12} {job.get('name', '?')}")
        if run.get("html_url"):
            print(f"  {run['html_url']}")
        for job in run.get("_jobs") or []:
            if job.get("status") == "failure":
                show_failure_tail(call, job, token)

    if any(r.get("status") not in FINISHED for r in runs):
        return 3
    return 0 if all(r.get("status") == "success" for r in runs) else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
