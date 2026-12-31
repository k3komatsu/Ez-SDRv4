#!/usr/bin/env python3
"""Builds what a release hands out, from the committed HEAD, into <out>; publishes nothing.

    dist.py wheel <out>               the Python package with the simulated radio's server inside (static, any x86_64 Linux)
    dist.py image [--uhd 4.10]        the USRP server's image, tagged <package version>-uhd<UHD> in the local docker only
    dist.py check <wheel>             installs the wheel in clean containers and runs examples/minimal.py
"""

import sys

sys.dont_write_bytecode = True
import argparse
import json
import pathlib
import re
import shutil
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = pathlib.Path(__file__).resolve().parents[3]
TARGET = "x86_64-unknown-linux-musl"
# musl is linked in, so neither tag's libc is used.
PLATFORM = "manylinux_2_17_x86_64.manylinux2014_x86_64.musllinux_1_1_x86_64"
# Old and new glibc, and musl.
CLEAN = ["python:3.9-slim-bullseye", "python:3.13-slim", "python:3.12-alpine"]
# The Ubuntu release each UHD image is built on (its libraries need that glibc).
RUNTIME = {"4.10": "ubuntu:26.04", "4.11": "ubuntu:26.04"}


def run(*argv, **kw):
    return subprocess.run([str(a) for a in argv], check=True, **kw)


def output(*argv, **kw):
    return run(*argv, stdout=subprocess.PIPE, text=True, **kw).stdout


def clone(to: pathlib.Path) -> str:
    """A clean clone of HEAD, with its `.git`, from which build.rs reads the revision."""
    if output("git", "-C", ROOT, "status", "--porcelain"):
        sys.exit("dist: the tree is not clean; commit first")
    run("git", "clone", "-q", "--depth", "1", f"file://{ROOT}", to)
    return output("git", "-C", to, "rev-parse", "HEAD").strip()


def version(tree: pathlib.Path) -> str:
    found = {re.search(r'^(?:__)?version(?:__)? = "(.+)"$', (tree / name).read_text(), re.M)[1] for name in ("python/pyproject.toml", "python/ezsdr/__init__.py")}
    if len(found) != 1:
        sys.exit(f"dist: pyproject.toml and __init__.py state different versions: {found}")
    return found.pop()


def notices(tree: pathlib.Path, *features: str) -> str:
    """The licence texts of every crate the server links, built with ``features``; Rust's standard library has a file of its own beside it."""
    used = set(output("cargo", "tree", "--locked", "-p", "ezsdr-server", "-e", "normal", "--target", TARGET, *features, "--prefix", "none", "--format", "{p}", cwd=tree).splitlines())
    used = {" ".join(line.split()[:2]) for line in used if line}
    parts = ["ezsdr-server links the software below, each under its own terms. Rust's standard library: RUST_STD_LICENSES.html."]
    for package in json.loads(output("cargo", "metadata", "--locked", "--format-version", "1", cwd=tree))["packages"]:
        if f"{package['name']} v{package['version']}" not in used or package["source"] is None:
            continue
        files = sorted(p for p in pathlib.Path(package["manifest_path"]).parent.iterdir() if re.match(r"(?i)(licen[sc]e|copying|copyright|notice|unlicense)", p.name) and p.is_file())
        if not files:
            sys.exit(f"dist: {package['name']} {package['version']} ({package['license']}) ships no licence text; add it by hand")
        parts += [f"==== {package['name']} {package['version']} ({package['license']}): {p.name} ====\n{p.read_text(errors='replace')}" for p in files]
    return "\n\n".join(parts)


def wheel(out: pathlib.Path) -> None:
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ezsdr-dist-") as scratch:
        tree, static = pathlib.Path(scratch, "src"), pathlib.Path(scratch, "static")
        clone(tree)
        version(tree)
        run("docker", "build", "-q", "-f", tree / "docker/server/Dockerfile", "--target", "static", "--output", static, tree)
        package = tree / "python"
        (package / "ezsdr/bin").mkdir()
        shutil.copy(static / "ezsdr-server", package / "ezsdr/bin/ezsdr-server")
        (package / "ezsdr/bin/ezsdr-server").chmod(0o755)
        (package / "ezsdr/bin/THIRD_PARTY_LICENSES").write_text(f"{notices(tree)}\n\n==== musl ====\n{(static / 'musl-copyright').read_text()}")
        shutil.copy(static / "RUST_STD_LICENSES.html", package / "ezsdr/bin")
        shutil.copy(tree / "LICENSE", package / "LICENSE")
        shutil.copy(tree / "README.md", package / "README.md")
        # In a container, so that the maintainer's Python needs no build tools.
        build = f"pip install -q --root-user-action=ignore build wheel twine && python -m build -q --wheel -o /tmp/w /p && python -m wheel tags --remove --platform-tag {PLATFORM} /tmp/w/*.whl && python -m twine check /tmp/w/*.whl && cp /tmp/w/*.whl /o/"
        run("docker", "run", "--rm", "-v", f"{package}:/p0:ro", "-v", f"{out.resolve()}:/o", "python:3.13-slim", "sh", "-c", f"cp -r /p0 /p && {build} && chown {out.stat().st_uid}:{out.stat().st_gid} /o/*.whl")


def image(uhd: str) -> None:
    if uhd not in RUNTIME:
        sys.exit(f"dist: UHD {uhd} is not one of {', '.join(RUNTIME)}")
    with tempfile.TemporaryDirectory(prefix="ezsdr-dist-") as scratch:
        tree = pathlib.Path(scratch, "src")
        revision = clone(tree)
        tag = f"ghcr.io/k3komatsu/ezsdr-server:{version(tree)}-uhd{uhd}"
        (tree / "THIRD_PARTY_LICENSES").write_text(notices(tree, "--features", "uhd"))
        run("docker", "build", "-q", "--pull", "-f", tree / "docker/server/Dockerfile", "--target", "usrp", "--build-arg", f"UHD_VERSION={uhd}",
            "--build-arg", f"RUNTIME={RUNTIME[uhd]}", "--build-arg", f"REVISION={revision}", "-t", tag, tree)  # fmt: skip
        run("docker", "run", "--rm", "--read-only", tag, "--list-stages", stdout=subprocess.DEVNULL)
        print(tag)


def check(path: pathlib.Path) -> None:
    def one(base):
        script = "pip install -q --root-user-action=ignore /w/*.whl && cd /tmp && python /e/minimal.py"
        return base, subprocess.run(["docker", "run", "--rm", "-v", f"{path.resolve()}:/w/{path.name}:ro", "-v", f"{ROOT}/python/examples:/e:ro", base, "sh", "-c", script], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

    with ThreadPoolExecutor() as pool:
        results = list(pool.map(one, CLEAN))
    for base, done in results:
        print(f"{'PASS' if done.returncode == 0 else 'FAIL'}  {base}\n{done.stdout if done.returncode else ''}", end="")
    if any(done.returncode for _, done in results):
        sys.exit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("wheel").add_argument("out", type=pathlib.Path)
    commands.add_parser("image").add_argument("--uhd", default="4.10")
    commands.add_parser("check").add_argument("wheel", type=pathlib.Path)
    given = parser.parse_args()
    if given.command == "wheel":
        wheel(given.out)
    elif given.command == "image":
        image(given.uhd)
    else:
        check(given.wheel)
