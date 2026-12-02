#!/usr/bin/env python3
"""Loopback-only DNS recovery tests: real yt-dlp, HTTP redirects and verified TLS."""
import functools
import http.server
import json
import os
from pathlib import Path
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest

from download_smoke import Session

REAL_YTDLP = shutil.which("yt-dlp")
PROXY_KEYS = ("http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY", "no_proxy")


class Handler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", self.server.redirect)
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            super().do_GET()


class NetworkTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not REAL_YTDLP or not shutil.which("openssl"):
            raise unittest.SkipTest("Install yt-dlp and openssl for network integration checks")
        try:
            probe = socket.socket()
            probe.bind(("127.0.0.1", 0))
            probe.close()
        except OSError as error:
            if os.environ.get("ASCII_NETWORK_TESTS_REQUIRED") == "1":
                raise
            raise unittest.SkipTest(f"Loopback sockets unavailable in this sandbox: {error}")
        cls.temporary = tempfile.TemporaryDirectory(prefix="ascii-network-tests-")
        cls.root = Path(cls.temporary.name)
        cls.media = cls.root / "video.mp4"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=12",
                        "-t", "3", "-c:v", "mpeg4", str(cls.media)], check=True)
        cls.cert, key = cls.root / "cert.pem", cls.root / "key.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                        "-subj", "/CN=cdn.invalid", "-addext", "subjectAltName=DNS:cdn.invalid",
                        "-keyout", str(key), "-out", str(cls.cert)], capture_output=True, check=True)
        handler = functools.partial(Handler, directory=str(cls.root))
        cls.https = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cls.cert, key)
        cls.https.socket = context.wrap_socket(cls.https.socket, server_side=True)
        cls.http = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        cls.http.redirect = f"https://cdn.invalid:{cls.https.server_port}/video.mp4"
        cls.threads = [threading.Thread(target=server.serve_forever, daemon=True) for server in (cls.http, cls.https)]
        for thread in cls.threads:
            thread.start()

    @classmethod
    def tearDownClass(cls):
        for server in (cls.http, cls.https):
            server.shutdown()
            server.server_close()
        for thread in cls.threads:
            thread.join()
        cls.temporary.cleanup()

    def setUp(self):
        self.case = Path(tempfile.mkdtemp(dir=self.root))
        commands = self.case / "commands"
        commands.mkdir()
        self.log = self.case / "dns.jsonl"
        self.attempts = self.case / "attempts.txt"
        self.downloads = self.case / "tmp"
        self.downloads.mkdir()
        self.env = {**os.environ, "TERM": "xterm-256color", "TMPDIR": str(self.downloads),
                    "PATH": str(commands) + os.pathsep + os.environ["PATH"],
                    "TEST_DNS_LOG": str(self.log), "TEST_ATTEMPTS": str(self.attempts),
                    "SSL_CERT_FILE": str(self.cert)}
        for key in (*PROXY_KEYS, "TMUX", "STY"):
            self.env.pop(key, None)
        info = self.case / "info.json"
        info.write_text(json.dumps({"id": "relay", "title": "relay clip", "ext": "mp4",
                                    "url": f"http://video.invalid:{self.http.server_port}/redirect",
                                    "extractor": "generic", "extractor_key": "Generic", "is_live": False}))
        wrapper = commands / "yt-dlp"
        wrapper.write_text(f"#!{sys.executable}\n" + f"program={REAL_YTDLP!r}\ninfo={str(info)!r}\ncert={str(self.cert)!r}\n" + r'''
import os, sys
from pathlib import Path
args=sys.argv[1:]
if '--help' not in args:
    relayed=os.environ.get('http_proxy','').startswith('http://ascii:')
    with open(os.environ['TEST_ATTEMPTS'],'a') as log:
        log.write(str(relayed)+'\n')
    if os.environ.get('TEST_AUTO_RETRY') and not relayed:
        print("ERROR: Failed to resolve 'video.invalid'",file=sys.stderr)
        raise SystemExit(1)
    args=['--load-info-json',info,*args[:args.index('--')],'--compat-options','no-certifi','--retries','0']
os.execv(program,[program,*args])
''')
        wrapper.chmod(0o755)
        curl = commands / "curl"
        curl.write_text(f"#!{sys.executable}\n" + r'''
import json, os, sys, time
from urllib.parse import urlsplit, parse_qs
args=sys.argv[1:]
assert '--insecure' not in args and '-k' not in args
url=args[-1]
parsed=urlsplit(url)
fields=parse_qs(parsed.query)
with open(os.environ['TEST_DNS_LOG'],'a') as log:
    log.write(json.dumps({'provider':parsed.hostname,'host':fields['name'][0],'pid':os.getpid()})+'\n')
if os.environ.get('TEST_DNS_SLEEP'):
    time.sleep(60)
if os.environ.get('TEST_PROVIDER_FAILURE') and parsed.hostname=='cloudflare-dns.com':
    raise SystemExit(28)
status=3 if os.environ.get('TEST_NXDOMAIN') else 0
record=int(fields['type'][0])
answer=[] if status else [{'name':fields['name'][0]+'.','type':record,'TTL':60,'data':'127.0.0.1' if record==1 else '::1'}]
print(json.dumps({'Status':status,'Question':[{'name':fields['name'][0]+'.','type':record}],'Answer':answer}))
''')
        curl.chmod(0o755)

    def test_https_dns_handles_redirect_and_separate_cdn_host(self):
        session = Session("https://example.test/clip", self.case, self.env, extra=("--dns", "doh"))
        session.wait("\x1b[37;1H", timeout=20)
        session.send(b"q")
        session.finish()
        entries = [json.loads(line) for line in self.log.read_text().splitlines()]
        self.assertEqual({entry['host'] for entry in entries}, {'video.invalid', 'cdn.invalid'})
        self.assertTrue(all(entry['provider']=='cloudflare-dns.com' for entry in entries))
        self.assertEqual(list(self.downloads.glob('ascii-download-*')), [])

    def test_auto_retries_once_and_uses_backup_provider(self):
        self.env['TEST_AUTO_RETRY'] = '1'
        self.env['TEST_PROVIDER_FAILURE'] = '1'
        session = Session("https://example.test/clip", self.case, self.env)
        session.wait("\x1b[37;1H", timeout=20)
        session.send(b"q")
        session.finish()
        self.assertEqual(self.attempts.read_text().splitlines(), ['False','True'])
        providers = {json.loads(line)['provider'] for line in self.log.read_text().splitlines()}
        self.assertEqual(providers, {'cloudflare-dns.com','dns.google'})

    def test_system_mode_does_not_send_dns_to_public_resolvers(self):
        self.env['TEST_AUTO_RETRY'] = '1'
        session = Session("https://example.test/clip", self.case, self.env, extra=("--dns", "system"))
        session.finish(code=1)
        self.assertFalse(self.log.exists())
        self.assertEqual(self.attempts.read_text().splitlines(), ['False'])

    def test_nxdomain_is_reported_without_trying_to_override_it(self):
        self.env['TEST_NXDOMAIN'] = '1'
        session = Session("https://example.test/clip", self.case, self.env, extra=("--dns", "doh"))
        session.finish(code=1)
        self.assertIn(b'DNS lookup failed',session.output)
        self.assertTrue(all(json.loads(line)['provider']=='cloudflare-dns.com' for line in self.log.read_text().splitlines()))
        self.assertEqual(list(self.downloads.glob('ascii-download-*')), [])

    def test_cancellation_stops_inflight_dns_helper(self):
        import time
        self.env['TEST_DNS_SLEEP'] = '1'
        session = Session("https://example.test/clip", self.case, self.env, extra=("--dns", "doh"))
        deadline = time.monotonic() + 8
        while not self.log.exists() or not self.log.read_text().strip():
            session.read()
            self.assertLess(time.monotonic(), deadline)
        pid = json.loads(self.log.read_text().splitlines()[0])['pid']
        start = time.monotonic()
        session.send(b'q')
        session.finish()
        self.assertLess(time.monotonic() - start, 3)
        self.assertFalse(Path(f'/proc/{pid}').exists(), 'DNS helper was not reaped')
        self.assertEqual(list(self.downloads.glob('ascii-download-*')), [])

    def test_untrusted_https_certificate_still_fails(self):
        self.env.pop('SSL_CERT_FILE', None)
        session = Session("https://example.test/clip", self.case, self.env, extra=("--dns", "doh"))
        session.finish(code=1)
        self.assertIn(b'certificate', session.output.lower())
        self.assertNotIn(b'DNS lookup failed', session.output)


if __name__ == '__main__':
    unittest.main(argv=[sys.argv[0]], verbosity=2)
