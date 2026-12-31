#!/usr/bin/env python3
"""Settles the parts of a desktop merge that need no judgement (docs/web-sync.md).

Run from the repository root while `git merge` waits on conflicts: merge.py <base> <ours> <theirs>
- translation catalogs: the desktop's, plus the messages only the web version has
- messages.pot: the desktop's (the i18n test rewrites it from the source afterwards)
- Cargo.lock: the desktop's, plus the packages only the web version has
"""
import pathlib
import re
import subprocess
import sys

BASE, OURS, THEIRS = sys.argv[1:4]


def show(ref, path):
    done = subprocess.run(["git", "show", f"{ref}:{path}"], capture_output=True, text=True)
    return done.stdout if done.returncode == 0 else ""


def files(ref, folder):
    done = subprocess.run(
        ["git", "ls-tree", "--name-only", ref, folder], capture_output=True, text=True, check=True
    )
    return done.stdout.split()


def entries(text):
    return [entry for entry in re.split(r"\n[ \t]*\n", text.strip("\n")) if entry.strip()]


def key(entry):
    """(context, message) of a catalog entry, or None for one without a message."""

    def words(field):
        found = re.search(rf'^{field} ((?:".*"\n?)+)', entry, re.M)
        return "".join(re.findall(r'"(.*)"', found.group(1))) if found else None

    message = words("msgid")
    return None if message is None else (words("msgctxt"), message)


def catalog(path):
    base = {key(entry) for entry in entries(show(BASE, path))}
    theirs = entries(show(THEIRS, path))
    held = {key(entry) for entry in theirs}
    added = [e for e in entries(show(OURS, path)) if key(e) not in base and key(e) not in held]
    return "\n\n".join(theirs + added) + "\n", len(added)


def packages(text):
    return {
        tuple(re.findall(r'^(?:name|version) = "(.*)"', block, re.M)[:2]): block.strip("\n")
        for block in text.split("[[package]]\n")[1:]
    }


def lock():
    text = show(THEIRS, "Cargo.lock")
    held = packages(text)
    base_names = {name for name, _ in packages(show(BASE, "Cargo.lock"))}
    names = {name for name, _ in held}
    added = {
        k: block
        for k, block in packages(show(OURS, "Cargo.lock")).items()
        if k[0] not in names and k[0] not in base_names
    }
    held.update(added)
    head = text.split("[[package]]\n")[0]
    return head + "\n".join(f"[[package]]\n{held[k]}\n" for k in sorted(held)), len(added)


for path in files(THEIRS, "assets/locales/"):
    if path.endswith(".po"):
        text, added = catalog(path)
        pathlib.Path(path).write_text(text)
        print(f"{path}: kept {added} web messages")
    elif path.endswith(".pot"):
        pathlib.Path(path).write_text(show(THEIRS, path))
text, added = lock()
pathlib.Path("Cargo.lock").write_text(text)
print(f"Cargo.lock: kept {added} web packages")
