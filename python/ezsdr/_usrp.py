"""``ezsdr-server-usrp``: ezsdr-server with UHD, in the container image of this package's version (design/16 A8)."""

import os
import re
import shutil
import sys
from importlib import metadata
from typing import List, Mapping

IMAGE = "ghcr.io/k3komatsu/ezsdr-server"


def command(args: List[str], environ: Mapping[str, str], cwd: str) -> List[str]:
    """The ``docker run`` that serves ``args``. The server sees the working directory, ``--runs-dir``'s and the file
    ``EZSDR_PROFILE`` names, each at its own path. The rest is read-only, so a capture directory elsewhere is refused and not lost with the container."""
    uhd = environ.get("EZSDR_UHD") or "4.10"
    if not re.fullmatch(r"\d+\.\d+", uhd):
        sys.exit(f"ezsdr-server-usrp: EZSDR_UHD is {uhd!r}; give a UHD version such as 4.10")
    shared = {cwd: cwd}
    args = list(args)
    if "--runs-dir" in args[:-1]:
        at = args.index("--runs-dir") + 1
        args[at] = os.path.abspath(os.path.join(cwd, args[at]))
        os.makedirs(args[at], exist_ok=True)  # docker would make it as root
        shared[args[at]] = args[at]
    # The client kills the docker command after 30 s, which does not reach the container: the server ends itself then.
    env = ["-e", f"EZSDR_SERVER_FAILSTOP_SECS={environ.get('EZSDR_SERVER_FAILSTOP_SECS') or 30}"]
    if environ.get("EZSDR_PROFILE"):
        profile = os.path.abspath(os.path.join(cwd, environ["EZSDR_PROFILE"]))
        shared[profile] = os.path.realpath(profile) + ",readonly"
        env += ["-e", f"EZSDR_PROFILE={profile}"]
    mounts = []
    for path, source in sorted(shared.items()):
        if path == "/" or "," in source.replace(",readonly", "") + path or '"' in source + path:
            sys.exit(f"ezsdr-server-usrp: {path!r} cannot be shared with the container; work in another directory")
        mounts += ["--mount", f"type=bind,target={path},source={source}"]
    image = f"{IMAGE}:{metadata.version('ezsdr')}-uhd{uhd}"
    # The host's network reaches the USRP; SYS_NICE and rtprio let UHD raise its threads' priority; --init passes signals on.
    return ["docker", "run", "-i", "--rm", "--init", "--read-only", "--network=host", "--cap-add=SYS_NICE", "--ulimit", "rtprio=99",
            "--user", f"{os.getuid()}:{os.getgid()}", *mounts, "-w", cwd, *env, image, *args]


def main() -> None:
    if not shutil.which("docker"):
        sys.exit("ezsdr-server-usrp: docker was not found; install it, or build ezsdr-server with UHD from source (README)")
    argv = command(sys.argv[1:], os.environ, os.getcwd())
    os.execvp(argv[0], argv)
