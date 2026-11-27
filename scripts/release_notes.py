#!/usr/bin/env python3
"""Release notes grouped by conventional-commit type.

  python scripts/release_notes.py --repo OWNER/NAME --tag v1.2.0 [--previous v1.1.0]
"""

import argparse
import re
import subprocess

GROUPS = [
    ("feat", "✨ Features"),
    ("fix", "🐛 Fixes"),
    ("perf", "⚡ Performance"),
    ("refactor", "♻️ Refactoring"),
    ("docs", "📝 Documentation"),
    ("test", "✅ Tests"),
    ("build", "📦 Build"),
    ("ci", "🔧 CI"),
    ("chore", "🧹 Chores"),
]
SUBJECT = re.compile(r"^(?P<type>[a-z]+)(\((?P<scope>[^)]+)\))?(?P<bang>!)?: (?P<text>.+)$")


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--tag", required=True)
    ap.add_argument("--previous", default="")
    args = ap.parse_args()

    rev = f"{args.previous}..{args.tag}" if args.previous else args.tag
    log = git("log", rev, "--no-merges", "--pretty=format:%H%x1f%s")
    url = f"https://github.com/{args.repo}"
    grouped: dict[str, list[str]] = {}
    breaking: list[str] = []
    for line in log.splitlines():
        sha, subject = line.split("\x1f", 1)
        if subject.startswith("chore(release)"):
            continue
        m = SUBJECT.match(subject)
        kind = m.group("type") if m and m.group("type") in dict(GROUPS) else "other"
        text = m.group("text") if m else subject
        if m and m.group("scope"):
            text = f"**{m.group('scope')}:** {text}"
        entry = f"- {text} ([{sha[:7]}]({url}/commit/{sha}))"
        grouped.setdefault(kind, []).append(entry)
        if m and m.group("bang"):
            breaking.append(entry)

    out = []
    if breaking:
        out += ["### ⚠️ Breaking changes", *breaking, ""]
    for kind, title in [*GROUPS, ("other", "Other changes")]:
        if grouped.get(kind):
            out += [f"### {title}", *reversed(grouped[kind]), ""]
    if args.previous:
        out.append(f"**Full changelog:** {url}/compare/{args.previous}...{args.tag}")
    else:
        out.append("_First release._")
    print("\n".join(out))


if __name__ == "__main__":
    main()
