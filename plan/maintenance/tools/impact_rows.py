#!/usr/bin/env python3
"""Print the ids of the mutation rows a change can affect, for a sub-step's commit (AGENTS.md §7).

Usage (from the root of the checkout to judge, which may be another worktree):
    python3 <path>/impact_rows.py --base <commit>      # ids, space-separated, for remote_mutate.py
    python3 <path>/impact_rows.py --self-test

The change is `git diff <base>` of the working tree plus untracked files. A row is selected when:
- its `file` changed, or it is new or changed in its mutations.json since <base>;
- it is a Rust row whose crate (where its test runs) is a changed crate or depends on one
  (normal and dev dependencies, transitively, from `cargo metadata`);
- it is a Python row and `python/` changed, or a crate the server is built from changed.
A change to schemas/ counts as a change of ezsdr-kernel; a change to Cargo.toml, Cargo.lock,
rust-toolchain*, mutate.py, anchor.py, schema.py or remote_mutate.py selects every row. Documents
(design/, plan/ outside the tools, *.md) select only rows that mutate them.
The full lists still run before Sol's code review and at the gate. Standard library only.
"""
import json
import pathlib
import subprocess
import sys
sys.dont_write_bytecode = True

TOOLS = "plan/maintenance/tools/"
EVERYTHING = ("Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml",
              TOOLS + "mutate.py", TOOLS + "anchor.py", TOOLS + "schema.py", TOOLS + "remote/remote_mutate.py")


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def changed_files(base):
    files = set(git("diff", "--name-only", base).split())
    files |= set(git("ls-files", "--others", "--exclude-standard").split())
    return files


def crate_graph():
    meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps"],
                                     check=True, capture_output=True, text=True).stdout)
    names = {p["name"] for p in meta["packages"]}
    return {p["name"]: {d["name"] for d in p["dependencies"] if d["name"] in names} - {p["name"]}
            for p in meta["packages"]}


def closure(graph, crate):
    seen, todo = set(), [crate]
    while todo:
        for dep in graph.get(todo.pop(), ()):
            if dep not in seen:
                seen.add(dep)
                todo.append(dep)
    return seen | {crate}


def list_files():
    return [TOOLS + "mutations.json"] + sorted(str(p) for p in pathlib.Path("plan").glob("phase*/tools/mutations.json"))


def rows_at(base, path):
    try:
        return {r["id"]: r for r in json.loads(git("show", f"{base}:{path}"))}
    except subprocess.CalledProcessError:
        return {}


def select(rows, old_rows, files, graph):
    if any(f in EVERYTHING for f in files):
        return [r["id"] for r in rows]
    crates = {f.split("/")[1] for f in files if f.startswith("crates/")}
    if any(f.startswith("schemas/") for f in files):
        crates.add("ezsdr-kernel")
    server = closure(graph, "ezsdr-server") if "ezsdr-server" in graph else set()
    python = any(f.startswith("python/") for f in files) or bool(crates & server)
    out = []
    for r in rows:
        hit = r["file"] in files or old_rows.get(r["id"]) != r
        if "python" in r:
            hit = hit or python
        elif "crate" in r:
            hit = hit or bool(closure(graph, r["crate"]) & crates)
        if hit:
            out.append(r["id"])
    return out


def self_test():
    graph = {"ezsdr-kernel": set(), "r": {"ezsdr-kernel"}, "u": {"r", "s"}, "s": {"ezsdr-kernel"}, "ezsdr-server": {"u"}, "a": {"ezsdr-server"}}
    rows = [{"id": "K", "file": "crates/ezsdr-kernel/src/x.rs", "crate": "ezsdr-kernel"},
            {"id": "U", "file": "crates/u/src/x.rs", "crate": "u"},
            {"id": "A", "file": "crates/a/src/x.rs", "crate": "a"},
            {"id": "P", "file": "python/ezsdr/s.py", "python": "t"},
            {"id": "D", "file": "design/02.md", "crate": "ezsdr-kernel"}]
    old = {r["id"]: r for r in rows}
    assert select(rows, old, {"crates/s/src/y.rs"}, graph) == ["U", "A", "P"]
    assert select(rows, old, {"crates/a/tests/t.rs"}, graph) == ["A"]
    assert select(rows, old, {"schemas/x.json"}, graph) == ["K", "U", "A", "P", "D"]
    assert select(rows, old, {"python/ezsdr/s.py", "design/02.md"}, graph) == ["P", "D"]
    assert select(rows, {k: v for k, v in old.items() if k != "U"}, set(), graph) == ["U"]
    assert select(rows, old, {"Cargo.lock"}, graph) == ["K", "U", "A", "P", "D"]
    assert select(rows, old, {TOOLS + "schema.py"}, graph) == ["K", "U", "A", "P", "D"]
    print("impact_rows self-test: ok")


def main():
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    if len(sys.argv) != 3 or sys.argv[1] != "--base":
        sys.exit(__doc__)
    base = sys.argv[2]
    files, graph = changed_files(base), crate_graph()
    ids = []
    for path in list_files():
        ids += select(json.load(open(path)), rows_at(base, path), files, graph)
    print(" ".join(dict.fromkeys(ids)))
    print(f"impact_rows: {len(dict.fromkeys(ids))} rows from {len(files)} changed files", file=sys.stderr)


if __name__ == "__main__":
    main()
