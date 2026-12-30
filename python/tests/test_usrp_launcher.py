"""``ezsdr-server-usrp``: what it asks docker for, without docker; and how a server's name is found (design/16 A8)."""

import os
import stat
import tempfile
import unittest
from unittest import mock

import ezsdr
from ezsdr import _client, _usrp


class Launcher(unittest.TestCase):
    def setUp(self) -> None:
        self.dir = os.path.realpath(self._temporary())
        patch = mock.patch.object(_usrp.metadata, "version", return_value="4.0.0")
        patch.start()
        self.addCleanup(patch.stop)

    def _temporary(self) -> str:
        made = tempfile.TemporaryDirectory()
        self.addCleanup(made.cleanup)
        return made.name

    def mounts(self, argv: list) -> list:
        return [argv[at + 1] for at, word in enumerate(argv) if word == "--mount"]

    def bind(self, path: str) -> str:
        return f"type=bind,target={path},source={path}"

    def test_a8_the_image_is_this_packages_version_and_the_uhd_is_chosen(self) -> None:
        self.assertEqual(_usrp.command([], {}, self.dir)[-1], "ghcr.io/k3komatsu/ezsdr-server:4.0.0-uhd4.10")
        self.assertEqual(_usrp.command([], {"EZSDR_UHD": "4.11"}, self.dir)[-1], "ghcr.io/k3komatsu/ezsdr-server:4.0.0-uhd4.11")

    def test_a8_every_directory_the_server_writes_or_reads_is_shared(self) -> None:
        work, runs, lab = (os.path.join(self.dir, name) for name in ("work", "data/runs", "lab"))
        os.mkdir(work)
        argv = _usrp.command(["--runs-dir", "../data/runs"], {"EZSDR_PROFILE": os.path.join(lab, "p.json"), "EZSDR_SERVER_FAILSTOP_SECS": "5"}, work)
        self.assertEqual(self.mounts(argv), [self.bind(runs), self.bind(f"{lab}/p.json") + ",readonly", self.bind(work)])
        self.assertIn("--read-only", argv)
        self.assertEqual(argv[-2:], ["--runs-dir", runs])
        self.assertTrue(os.path.isdir(runs), "docker would make it as root")
        self.assertIn(f"EZSDR_PROFILE={lab}/p.json", argv)
        self.assertIn("EZSDR_SERVER_FAILSTOP_SECS=5", argv)
        self.assertIn("EZSDR_SERVER_FAILSTOP_SECS=30", _usrp.command([], {}, work))

    def test_a8_a_directory_that_cannot_be_shared_is_refused(self) -> None:
        for path in ("/", "/a,b"):
            with self.assertRaises(SystemExit) as refused:
                _usrp.command([], {}, path)
            self.assertIn("cannot be shared", str(refused.exception))
        with self.assertRaisesRegex(SystemExit, "EZSDR_UHD is '4.10@sha256:0'"):
            _usrp.command([], {"EZSDR_UHD": "4.10@sha256:0"}, self.dir)


class Finding(unittest.TestCase):
    def test_a8_a_named_server_is_looked_up_on_path_then_beside_python(self) -> None:
        with tempfile.TemporaryDirectory() as scripts:
            path = os.path.join(scripts, "ezsdr-test-server")
            with open(path, "w") as file:
                file.write("#!/bin/sh\n")
            os.chmod(path, stat.S_IRWXU)
            with mock.patch.object(_client.sysconfig, "get_path", return_value=scripts):
                self.assertEqual(_client.find_server("ezsdr-test-server"), path)
            with self.assertRaisesRegex(ezsdr.Error, "'ezsdr-test-server' was not found on PATH"):
                _client.find_server("ezsdr-test-server")
        self.assertEqual(_client.find_server("/not/looked/up"), "/not/looked/up")


if __name__ == "__main__":
    unittest.main()
