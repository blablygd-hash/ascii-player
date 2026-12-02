#!/usr/bin/env python3
"""Offline URL playback, cancellation, process cleanup and durable MP4 exports."""
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import unittest

ROOT = Path(__file__).resolve().parent.parent
BINARY = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release/ascii-player"
REAL_YTDLP = shutil.which("yt-dlp")
URL = "https://www.youtube.com/watch?v=fixture&list=playlist&literal=$(false)"


class Session:
    def __init__(self, source, cwd, env, extra=()):
        self.master, self.slave = pty.openpty()
        self.resize(120, 40)
        self.original = termios.tcgetattr(self.slave)
        self.output = b""
        self.process = subprocess.Popen([str(BINARY), source, "--audio-output", "null", "--no-loop", *extra],
                                        stdin=self.slave, stdout=self.slave, stderr=self.slave, cwd=cwd, env=env)

    def resize(self, cols, rows):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def read(self, timeout=0.05):
        if select.select([self.master], [], [], timeout)[0]:
            try:
                self.output += os.read(self.master, 65536)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise

    def wait(self, marker, timeout=10):
        marker = marker.encode()
        deadline = time.monotonic() + timeout
        while marker not in self.output:
            self.read()
            if self.process.poll() is not None or time.monotonic() >= deadline:
                raise AssertionError(f"Missing {marker!r}: {self.output[-2000:]!r}")

    def send(self, keys):
        self.output = b""
        os.write(self.master, keys)

    def finish(self, code=0):
        deadline = time.monotonic() + 10
        while self.process.poll() is None and time.monotonic() < deadline:
            self.read()
        if self.process.poll() is None:
            self.process.kill()
            raise AssertionError("Player did not stop")
        self.read(0)
        assert self.process.returncode == code, self.output[-2000:]
        assert termios.tcgetattr(self.slave) == self.original, "Terminal was not restored"
        assert b"\x1b[?1049l" in self.output, "Alternate screen was not restored"
        os.close(self.master)
        os.close(self.slave)


MOCK = r'''
import json, os, shutil, subprocess, sys, time
from pathlib import Path
if '--help' in sys.argv:
    print('--js-runtimes --progress-delta')
    raise SystemExit(0)
args = sys.argv[1:]
directory = Path(args[args.index('--paths') + 1])
Path(os.environ['TEST_ARGUMENTS']).write_text(json.dumps(args))
mode = os.environ.get('TEST_MODE', 'success')
if mode in ('hang', 'orphan'):
    helper = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
    Path(os.environ['TEST_PIDS']).write_text(json.dumps([os.getpid(), helper.pid]))
    (directory / 'partial.part').write_bytes(b'incomplete')
    print('ASCII_PROGRESS:50|100|NA|10|5', flush=True)
    if mode == 'orphan':
        raise SystemExit(0)
    time.sleep(60)
if mode == 'error':
    print('ERROR: HTTP Error 404: video not found', file=sys.stderr, flush=True)
    raise SystemExit(1)
if mode == 'dns':
    print("WARNING: Failed to resolve 'www.youtube.com'. Retrying (1/3)...", file=sys.stderr, flush=True)
    print("ERROR: [youtube] Failed to resolve 'www.youtube.com': Name or service not known", file=sys.stderr, flush=True)
    raise SystemExit(1)
if mode == 'empty':
    raise SystemExit(0)
if mode == 'malformed':
    print('ASCII_FILE:invalid JSON', flush=True)
    time.sleep(60)
filename = directory / 'online ролик [test].mp4'
shutil.copyfile(os.environ['TEST_MEDIA'], filename)
if mode == 'outside':
    filename = Path(os.environ['TEST_MEDIA'])
print('ASCII_PROGRESS:100|NA|NA|NA|NA', file=sys.stderr, flush=True)
time.sleep(0.15)
for percent in (25, 50, 75, 100):
    print(f'ASCII_PROGRESS:{percent}|100|NA|50|1', file=sys.stderr, flush=True)
    time.sleep(0.15)
print('ASCII_POSTPROCESS:started', file=sys.stderr, flush=True)
time.sleep(0.1)
print('ASCII_FILE:' + json.dumps(str(filename)), flush=True)
'''


class DownloadTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory(prefix="ascii-url-tests-")
        cls.root = Path(cls.temporary.name)
        cls.media = cls.root / "fixture.mp4"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=12",
                        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-t", "3",
                        "-c:v", "mpeg4", "-c:a", "aac", str(cls.media)], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.temporary.cleanup()

    def setUp(self):
        self.case = Path(tempfile.mkdtemp(dir=self.root))
        self.bin = self.case / "bin"
        self.bin.mkdir()
        self.downloads = self.case / "downloads"
        self.downloads.mkdir()
        self.arguments = self.case / "arguments.json"
        self.pids = self.case / "pids.json"
        self.env = {**os.environ, "TERM": "xterm-256color", "COLORTERM": "truecolor",
                    "PATH": str(self.bin) + os.pathsep + os.environ["PATH"], "TMPDIR": str(self.downloads),
                    "TEST_MEDIA": str(self.media), "TEST_ARGUMENTS": str(self.arguments), "TEST_PIDS": str(self.pids)}
        for key in ("TMUX", "STY"):
            self.env.pop(key, None)
        self.mock = self.bin / "yt-dlp"
        self.mock.write_text(f"#!{sys.executable}\n" + MOCK)
        self.mock.chmod(0o755)

    def assert_clean(self):
        self.assertEqual(list(self.downloads.glob("ascii-download-*")), [], "Temporary download leaked")

    def test_download_progress_playback_export_and_cleanup(self):
        session = Session(URL, self.case, self.env)
        session.wait("Downloading [")
        session.resize(20, 8)
        session.wait("q / Ctrl-C: cancel")
        session.resize(120, 40)
        session.wait("\x1b[37;1H")
        args = json.loads(self.arguments.read_text())
        self.assertEqual(args[-2:], ["--", URL])
        self.assertIn("--no-playlist", args)
        self.assertEqual(args[args.index("--playlist-items") + 1], "1")
        directory = Path(args[args.index("--paths") + 1])
        self.assertTrue(directory.is_dir(), "Source was removed before playback")
        session.send(b" ")
        session.wait("\x1b[37;1H")
        session.send(b"\x05")
        session.wait("Export saved:", timeout=15)
        saved = list((self.case / "ascii-exports").glob("*.mp4"))
        self.assertEqual(len(saved), 1)
        session.send(b"q")
        session.finish()
        self.assert_clean()
        self.assertTrue(saved[0].is_file(), "Downloaded-source export was deleted with the temporary source")
        metadata = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-show_streams", "-show_format", "-of", "json", str(saved[0])]))
        self.assertTrue(any(stream["codec_type"] == "audio" for stream in metadata["streams"]))
        self.assertAlmostEqual(float(metadata["format"]["duration"]), 3, delta=0.15)

    def test_cancellation_stops_downloader_and_helpers(self):
        for mode, action in (("hang", b"q"), ("orphan", b"\x03"), ("hang", "sigterm")):
            with self.subTest(mode=mode, action=action):
                self.env["TEST_MODE"] = mode
                session = Session("https://vm.tiktok.com/fixture/", self.case, self.env)
                session.wait(" 50%")
                pids = json.loads(self.pids.read_text())
                if action == "sigterm":
                    session.process.send_signal(signal.SIGTERM)
                else:
                    session.send(action)
                session.finish()
                self.assert_clean()
                for pid in pids:
                    path = Path(f"/proc/{pid}/stat")
                    if path.exists():
                        self.assertEqual(path.read_text().split()[2], "Z", f"Download helper {pid} is still running")

    def test_failures_restore_terminal_and_remove_partial_download(self):
        for mode in ("error", "dns", "empty", "malformed", "outside"):
            with self.subTest(mode=mode):
                self.env["TEST_MODE"] = mode
                session = Session(URL, self.case, self.env)
                session.finish(code=1)
                self.assert_clean()
                self.assertIn(b"ascii-player:", session.output)
                self.assertTrue(self.media.is_file())
                if mode == "error":
                    self.assertIn(b"HTTP Error 404", session.output)
                if mode == "dns":
                    self.assertIn(b"DNS lookup failed", session.output)
                    self.assertNotIn(b"Retrying (1/3)", session.output)
                    self.assertNotIn(b"Check the URL and update", session.output)

    def test_missing_dependency_is_reported_without_affecting_local_files(self):
        self.mock.unlink()
        self.env["PATH"] = str(self.bin)
        session = Session(URL, self.case, self.env)
        session.finish(code=1)
        self.assertIn(b"Online videos need yt-dlp", session.output)
        self.assert_clean()
        for name in ("ffmpeg", "ffprobe", "fc-match"):
            (self.bin / name).symlink_to(shutil.which(name))
        session = Session(str(self.media), self.case, self.env)
        session.wait("\x1b[37;1H")
        session.send(b"q")
        session.finish()
        self.assert_clean()

    def test_explicit_and_environment_proxies_prevent_automatic_dns_override(self):
        for explicit in (True, False):
            with self.subTest(explicit=explicit):
                self.env['TEST_MODE'] = 'dns'
                extra = ('--proxy', 'http://127.0.0.1:45678') if explicit else ()
                if not explicit:
                    self.env['https_proxy'] = 'http://127.0.0.1:45678'
                session = Session(URL, self.case, self.env, extra=extra)
                session.finish(code=1)
                self.assertIn(b'DNS lookup failed', session.output)
                self.assertNotIn(b'Retrying with HTTPS DNS recovery', session.output)
                if explicit:
                    args = json.loads(self.arguments.read_text())
                    self.assertEqual(args[args.index('--proxy') + 1], 'http://127.0.0.1:45678')
                self.assert_clean()

    @unittest.skipUnless(REAL_YTDLP, "Install yt-dlp for the actual downloader protocol check")
    def test_actual_yt_dlp_progress_and_final_path_offline(self):
        # Feed yt-dlp local metadata and a local media URL, avoiding site/network
        # changes while exercising its real CLI, transfer and output templates.
        info = self.case / "info.json"
        info.write_text(json.dumps({"id": "offline", "title": "offline ролик", "ext": "mp4",
                                    "url": self.media.as_uri(), "webpage_url": "https://example.test/video",
                                    "extractor": "generic", "extractor_key": "Generic", "is_live": False}))
        self.mock.write_text(f"#!{sys.executable}\n" +
            "import os, sys\n" +
            f"program={REAL_YTDLP!r}\ninfo={str(info)!r}\n" +
            "args=sys.argv[1:]\n" +
            "if '--help' not in args:\n" +
            "    args=['--enable-file-urls','--load-info-json',info,*args[:args.index('--')]]\n" +
            "os.execv(program,[program,*args])\n")
        session = Session("https://example.test/video", self.case, self.env)
        session.wait("\x1b[37;1H")
        session.send(b"q")
        session.finish()
        self.assert_clean()


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0]], verbosity=2)
