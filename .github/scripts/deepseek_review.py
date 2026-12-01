#!/usr/bin/env python3
"""Ask a DeepSeek model to review pull requests. Standard library only.

Writes one Markdown review per PR to OUT_DIR, adds them to the job summary,
and optionally posts each one as a PR comment.
"""
import json
import os
import re
import sys
import urllib.error
import urllib.request

API = "https://api.deepseek.com"
GH = "https://api.github.com"
# Keep each request well under the model's context window.
MAX_CHARS = 300_000

PROMPT = """You are reviewing a pull request for Dual Pal, a cross-platform (Windows, macOS, Linux) \
dual-pane file manager written in Rust.

PR #{number}: {title}

{body}

List concrete problems only: correctness bugs, security issues (credential handling, path traversal, \
command injection, unsafe archive extraction), resource leaks, platform-specific breakage and missed \
edge cases. For each, give the file, the line, the severity (high/medium/low) and a concrete failure \
scenario. Skip style nits and praise. If you find nothing real, say so.
{part}
Diff:
```diff
{diff}
```"""


def http(url, data=None, headers=None, method=None, timeout=600):
    req = urllib.request.Request(url, data=data, headers=headers or {}, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read().decode("utf-8", "replace")


def gh(path, accept="application/vnd.github+json", data=None, method=None):
    headers = {"Authorization": f"Bearer {os.environ['GITHUB_TOKEN']}", "Accept": accept,
               "User-Agent": "deepseek-review"}
    if data is not None:
        data = json.dumps(data).encode()
        headers["Content-Type"] = "application/json"
    return http(f"{GH}{path}", data, headers, method)


def deepseek(model, prompt):
    body = json.dumps({"model": model, "messages": [{"role": "user", "content": prompt}],
                       "stream": False}).encode()
    headers = {"Authorization": f"Bearer {os.environ['DEEPSEEK_API_KEY']}",
               "Content-Type": "application/json"}
    out = json.loads(http(f"{API}/chat/completions", body, headers))
    return out["choices"][0]["message"]["content"], out.get("model", model)


def split_diff(diff):
    """Split a unified diff into chunks of whole files, each under MAX_CHARS."""
    files = re.split(r"(?m)^(?=diff --git )", diff)
    chunks, cur = [], ""
    for f in files:
        if cur and len(cur) + len(f) > MAX_CHARS:
            chunks.append(cur)
            cur = ""
        cur += f[:MAX_CHARS]
    if cur:
        chunks.append(cur)
    return chunks


def main():
    if not os.environ.get("DEEPSEEK_API_KEY"):
        sys.exit("DEEPSEEK_API_KEY secret is not set for this repository.")
    repo, model = os.environ["REPO"], os.environ["MODEL"].strip()
    out_dir = os.environ["OUT_DIR"]
    os.makedirs(out_dir, exist_ok=True)
    post = os.environ.get("POST_COMMENT", "false").lower() == "true"

    try:
        models = [m["id"] for m in json.loads(http(f"{API}/models", headers={
            "Authorization": f"Bearer {os.environ['DEEPSEEK_API_KEY']}"}))["data"]]
        print("Models available to this key:", ", ".join(models))
        if model not in models:
            sys.exit(f"Model '{model}' is not offered by the API. Pick one of: {', '.join(models)}")
    except urllib.error.HTTPError as e:
        sys.exit(f"DeepSeek API refused the key or request: HTTP {e.code} {e.read()[:300]!r}")

    summary = open(os.environ.get("GITHUB_STEP_SUMMARY", os.devnull), "a")
    failed = False
    for number in re.findall(r"\d+", os.environ["PRS"]):
        try:
            pr = json.loads(gh(f"/repos/{repo}/pulls/{number}"))
            diff = gh(f"/repos/{repo}/pulls/{number}", accept="application/vnd.github.v3.diff")
            chunks = split_diff(diff)
            parts, used = [], model
            for i, chunk in enumerate(chunks, 1):
                part = f"\n(This is part {i} of {len(chunks)} of the diff.)\n" if len(chunks) > 1 else ""
                text, used = deepseek(model, PROMPT.format(
                    number=number, title=pr["title"], body=(pr.get("body") or "")[:4000],
                    part=part, diff=chunk))
                parts.append(text if len(chunks) == 1 else f"### Part {i}/{len(chunks)}\n\n{text}")
            review = (f"## DeepSeek review of PR #{number}: {pr['title']}\n\n"
                      f"_Model: `{used}`, {len(chunks)} request(s)._\n\n" + "\n\n".join(parts) + "\n")
        except Exception as e:  # keep going with the other PRs
            failed = True
            review = f"## DeepSeek review of PR #{number}\n\nFailed: {e}\n"
        with open(os.path.join(out_dir, f"pr-{number}.md"), "w") as f:
            f.write(review)
        summary.write(review + "\n")
        print(review)
        if post and not review.startswith(f"## DeepSeek review of PR #{number}\n\nFailed"):
            gh(f"/repos/{repo}/issues/{number}/comments", data={"body": review}, method="POST")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
