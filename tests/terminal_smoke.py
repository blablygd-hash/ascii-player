#!/usr/bin/env python3
"""End-to-end PTY checks. Requires FFmpeg + libmpv, plays no audible test tones."""
import errno
import base64
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import zlib

ROOT = Path(__file__).resolve().parent.parent
BINARY = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release/ascii-player"


class Session:
    def __init__(self, video, extra=(), env=None, size=(120, 40), pixels=(0, 0),
                 looping=False, profile=None):
        self.master, self.slave = pty.openpty()
        self.profile = profile
        self.query_output = b""
        self.probes = 0
        self.resize(*size, pixels=pixels)
        self.original = termios.tcgetattr(self.slave)
        if env is None:
            env = {**os.environ, "TERM": "xterm-kitty", "COLORTERM": "truecolor"}
            for name in ("TMUX", "STY"):
                env.pop(name, None)
        self.process = subprocess.Popen(
            [str(BINARY), str(video), "--audio-output", "null",
             *(() if looping else ("--no-loop",)), *extra],
            stdin=self.slave, stdout=self.slave, stderr=self.slave, env=env,
        )
        self.output = b""

    def resize(self, width, height, pixels=(0, 0)):
        self.cells = width, height
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, *pixels))

    def read(self, timeout=0.05):
        if select.select([self.master], [], [], timeout)[0]:
            try:
                chunk = os.read(self.master, 65536)
                self.output += chunk
                if self.profile is not None:
                    self.query_output += chunk
                    while b"\x1b[c" in self.query_output:
                        query, self.query_output = self.query_output.split(b"\x1b[c", 1)
                        self.answer_probe(query)
                    self.query_output = self.query_output[-1024:]
            except OSError as error:
                if error.errno != errno.EIO:
                    raise

    def answer_probe(self, query):
        self.probes += 1
        profile = self.profile
        response = b""
        if profile.get("kitty") and b"\x1b_Ga=q," in query:
            response += f"\x1b_Gi={0x41534300};OK\x1b\\".encode()
        if profile.get("geometry", True):
            w, h = profile.get("cell", (8, 16))
            cols, rows = self.cells
            response += f"\x1b[4;{rows*h};{cols*w}t\x1b[6;{h};{w}t".encode()
        response += f"\x1b[?2026;{2 if profile.get('sync') else 0}$y\x1b[?80;2$y".encode()
        response += b"\x1b[?62;4;22c" if profile.get("sixel") else b"\x1b[?1;2c"
        os.write(self.master, response)

    def wait_for(self, text, timeout=7):
        needle = text.encode()
        deadline = time.monotonic() + timeout
        while needle not in self.output:
            self.read()
            if time.monotonic() > deadline or self.process.poll() is not None:
                raise AssertionError(f"Missing {text!r}: {self.output[-1800:]!r}")

    def send(self, keys):
        self.output = b""
        os.write(self.master, keys)

    def wait_frame(self, last_row=37, column=1):
        # Observe the last image row rather than relying on an on-screen menu.
        self.wait_for(f"\x1b[{last_row};{column}H")
        for label in (b"ASCII PLAYER", b"brightness", b"contrast", b"FPS", b"PLAYBACK HOTKEYS"):
            assert label not in self.output, f"Unexpected panel: {label!r}"

    def wait_graphic(self, timeout=7, synchronized=True):
        deadline = time.monotonic() + timeout
        while True:
            first, image, payload = None, None, bytearray()
            for match in re.finditer(rb"\x1b_G([^;]*);(.*?)\x1b\\", self.output, re.DOTALL):
                fields = dict(part.split(b"=", 1) for part in match[1].split(b",") if b"=" in part)
                if fields.get(b"a") == b"t":
                    first, payload = fields, bytearray(match[2])
                    image = None
                elif fields.get(b"a") == b"p" and first is not None and image is not None:
                    assert fields[b"i"] == first[b"i"], "Displayed a different image from the uploaded frame"
                    assert fields[b"q"] == b"2" and fields[b"C"] == b"1"
                    if not synchronized or b"\x1b[?2026l" in self.output[match.end():]:
                        return {**first, **fields}, image
                    break
                elif first is not None and b"m" in fields:
                    payload.extend(match[2])
                else:
                    continue
                assert len(match[2]) <= 4096, "Graphics payload chunk exceeds protocol limit"
                if first is not None and fields.get(b"m") == b"0":
                    image = zlib.decompress(base64.b64decode(payload, validate=True))
                    assert len(image) == int(first[b"s"]) * int(first[b"v"]) * 3
                    assert any(image), "ASCII raster is blank"
            self.read()
            if time.monotonic() > deadline or self.process.poll() is not None:
                raise AssertionError(f"Missing complete graphics frame: {self.output[-1500:]!r}")

    def wait_sixel(self, timeout=7, expected_size=None):
        deadline = time.monotonic() + timeout
        observed_sizes = set()
        while True:
            for match in re.finditer(rb'\x1bP0;1;0q"1;1;(\d+);(\d+).*?\x1b\\\x1b\[H', self.output, re.DOTALL):
                size = int(match[1]), int(match[2])
                observed_sizes.add(size)
                if expected_size is None or size == expected_size:
                    return size, match[0][:-3]
            self.read()
            if time.monotonic() > deadline or self.process.poll() is not None:
                raise AssertionError(f"Missing Sixel frame (expected size={expected_size}, observed={sorted(observed_sizes)}): {self.output[-1500:]!r}")

    def finish(self, expected=0, timeout=8):
        deadline = time.monotonic() + timeout
        while self.process.poll() is None and time.monotonic() < deadline:
            self.read()
        if self.process.poll() is None:
            self.process.kill()
            raise AssertionError("Player did not exit")
        self.read(0)
        assert self.process.returncode == expected, self.output[-1500:]
        assert termios.tcgetattr(self.slave) == self.original, "Terminal mode was not restored"
        if b"\x1b[?1049h" in self.output:
            assert b"\x1b[?1049l" in self.output, "Alternate screen was not restored"
        os.close(self.master)
        os.close(self.slave)


def fixture(path, duration, audio=True):
    args = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=24"]
    if audio:
        args += ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-c:a", "aac"]
    subprocess.run([*args, "-t", str(duration), "-c:v", "mpeg4", str(path)], check=True)


def assert_no_blank_graphics_updates(data, min_frames=3):
    """Apply protocol visibility rules at every chunk, including slow uploads."""
    loaded, visible, ids = set(), set(), set()
    syncing, started, upload_id = False, False, None
    frames = chunks = 0
    tokens = rb"\x1b\[\?2026[hl]|\x1b\[2J|\x1b_G([^;]*);(.*?)\x1b\\"
    for match in re.finditer(tokens, data, re.DOTALL):
        token = match[0]
        if token == b"\x1b[?2026h":
            assert not syncing, "Nested or unfinished synchronized update"
            syncing = True
        elif token == b"\x1b[?2026l":
            syncing = False
            if started:
                assert len(visible) == 1, "A complete frame was not visible after the swap"
        elif token == b"\x1b[2J":
            assert syncing or not started, "Screen was cleared between frames"
            visible.clear()
            loaded.clear()  # Kitty ED2 also destroys images with no placement.
        else:
            fields = dict(part.split(b"=", 1) for part in match[1].split(b",") if b"=" in part)
            action = fields.get(b"a")
            if action in (b"t", b"T"):
                upload_id = fields[b"i"]
                ids.add(upload_id)
                assert upload_id not in visible, "Uploading over the displayed frame blanks it"
                assert action == b"t" and not syncing, "Large upload must be hidden and outside the swap"
                loaded.discard(upload_id)
            if b"m" in fields:
                chunks += 1
                if fields[b"m"] == b"0":
                    loaded.add(upload_id)
                    upload_id = None
            elif action == b"p":
                assert syncing, "Frame placement was not synchronized"
                assert fields[b"i"] in loaded, "Frame displayed before upload completed"
                visible.add(fields[b"i"])
                frames += 1
                started = True
            elif action == b"d":
                visible.discard(fields[b"i"])
                loaded.discard(fields[b"i"])
        if started and not syncing:
            assert visible, "Blank screen appeared while the next frame was transferring"
        assert len(loaded) <= 2 and len(ids) <= 2, "Image buffers grew without bound"
    assert not syncing, "Synchronized output was left enabled"
    assert frames >= min_frames and chunks > frames, "Test needs several multi-chunk frames"
    return frames


with tempfile.TemporaryDirectory(prefix="ascii-player-test-") as temporary:
    directory = Path(temporary)
    video = directory / "ролик with spaces.mp4"
    fixture(video, 9)
    session = Session(video)
    session.wait_frame()
    session.send(b" ")
    session.wait_frame()
    session.read(0.15)
    session.output = b""
    session.read(0.15)
    assert not session.output, "Frames continued while paused"
    for keys, last_row, column in [
        (b"B", 37, 1), (b"N", 37, 1),
        (b"+", 37, 1), (b"m", 37, 1),
        (b"c", 37, 1), (b"[", 35, 6), (b"]", 37, 1), (b",", 37, 1),
    ]:
        session.send(keys)
        session.wait_frame(last_row, column)
    session.send(b"?")
    session.wait_for("PLAYBACK HOTKEYS")
    session.send(b"?")
    session.wait_frame()
    # Fragment arrow input across reads, as happens over SSH.
    session.send(b"\x1b[")
    session.read(0.08)
    os.write(session.master, b"C")
    session.wait_frame()
    session.send(b"0")
    session.wait_frame()
    session.send(b"a")
    session.wait_frame()
    for size, last_row in [((20, 8), 7), ((100, 32), 30), ((240, 80), 74), ((160, 45), 45)]:
        session.output = b""
        session.resize(*size)
        session.wait_frame(last_row)
    session.send(b"q")
    session.finish()
    print("PASS: controls, pause, seek, resize, Unicode path, quit, terminal restoration")

    session = Session(video, extra=("--width", "80"))
    session.wait_frame(31, 21)
    session.send(b"a")
    session.wait_frame()
    session.send(b"q")
    session.finish()
    print("PASS: explicit width limit and return to automatic full-window scaling")

    session = Session(video, extra=("--renderer", "kitty"))
    session.wait_frame()
    session.send(b" ")
    session.wait_frame()
    session.send(b"\x1b[A")
    first, raster = session.wait_graphic()
    assert (first[b"c"], first[b"r"]) == (b"120", b"34")
    session.send(b"\x1b[B")
    session.wait_frame()
    assert b"a=d,d=I" in session.output, "Graphic was not cleared when returning to text"
    session.send(b"q")
    session.finish()
    print("PASS: Up / Down switch between smaller ASCII glyphs and normal text")

    session = Session(video, extra=("--quality", "2", "--renderer", "kitty"))
    session.wait_graphic()
    session.send(b" ")
    base_header, base_raster = session.wait_graphic()
    session.send(b"\x1b[A")
    high_header, high_raster = session.wait_graphic()
    assert base_header[b"c"] == high_header[b"c"] == b"120"
    assert base_header[b"r"] == high_header[b"r"] == b"34"
    assert (base_header[b"s"], base_header[b"v"]) == (high_header[b"s"], high_header[b"v"])
    assert base_raster != high_raster, "Quality changed no glyph detail"
    session.send(b"?")
    session.wait_for("PLAYBACK HOTKEYS")
    assert b"a=d,d=I" in session.output, "Help did not clear the image"
    session.send(b"?")
    session.wait_graphic()
    session.output = b""
    session.resize(20, 8)
    small_header, _ = session.wait_graphic()
    assert small_header[b"c"] == b"20" and int(small_header[b"r"]) <= 8
    session.send(b"q")
    session.finish()
    assert b"a=d,d=I" in session.output, "Graphic was not freed on exit"
    print("PASS: greater density retains video size; resize, help, and cleanup work")

    for scale in ("0.5", "4"):
        session = Session(video, extra=("--quality", scale, "--renderer", "kitty"))
        session.wait_graphic()
        session.send(b"q")
        session.finish()
    print("PASS: quality range endpoints rasterize successfully")

    session = Session(video, extra=("--quality", "4", "--renderer", "kitty"),
                      size=(320, 90), pixels=(2560, 1440))
    large_header, _ = session.wait_graphic()
    assert (large_header[b"s"], large_header[b"v"]) == (b"2400", b"1350")
    deadline = time.monotonic() + 7
    while session.output.count(b"a=p,") < 4:
        session.read()
        assert time.monotonic() < deadline, "Full-screen frames stalled"
    end = session.output.rfind(b"\x1b[?2026l") + len(b"\x1b[?2026l")
    frames = assert_no_blank_graphics_updates(session.output[:end])
    session.send(b"q")
    session.finish()
    for image_id in (1095975753, 1095975754):
        assert f"a=d,d=I,i={image_id},".encode() in session.output, "A presentation buffer leaked"
    print(f"PASS: {frames} full-screen quality-4 frames stay visible throughout chunked uploads")

    # Replies, rather than TERM names, select a graphics protocol.
    plain_env = {**os.environ, "TERM": "xterm-256color", "COLORTERM": "", "TERM_PROGRAM": ""}
    for name in ("TMUX", "STY", "KITTY_WINDOW_ID"):
        plain_env.pop(name, None)
    for sync in (True, False):
        session = Session(video, extra=("--quality", "2"), env=plain_env,
                          profile={"kitty": True, "sync": sync})
        session.wait_graphic(synchronized=sync)
        assert session.probes == 1
        assert (b"\x1b[?2026h" in session.output) == sync
        session.send(b"q")
        session.finish()
    print("PASS: Kitty graphics selected by a capability reply under a generic TERM")

    for term, colorterm, expect_color in (("xterm-kitty", "truecolor", b"38;2;"),
                                        ("xterm-256color", "", b"38;5;"),
                                        ("vt100", "", None)):
        session = Session(video, extra=("--quality", "2"),
                          env={**plain_env, "TERM": term, "COLORTERM": colorterm}, profile={})
        session.wait_frame()
        assert b"a=t," not in session.output, "An emulator name incorrectly enabled graphics"
        assert b"\x1b[?2026h" not in session.output, "Unsupported synchronized output was enabled"
        if expect_color:
            assert expect_color in session.output
        else:
            assert b"38;5;" not in session.output and b"38;2;" not in session.output
        session.send(b"\x1b[A")
        session.wait_for("Text mode:")
        session.send(b"q")
        session.finish()
    print("PASS: text fallback, quality notice, and automatic truecolor / 256 / mono profiles")

    for profile, env in (({"sixel": True, "geometry": False}, plain_env),
                         ({"sixel": True, "kitty": True}, {**plain_env, "TMUX": "test-session"})):
        session = Session(video, extra=("--quality", "2"), env=env, profile=profile)
        session.wait_frame()
        assert b"a=t," not in session.output and b"\x1bP0;1;0q" not in session.output
        session.send(b"q")
        session.finish()
    print("PASS: Sixel requires pixel geometry; multiplexers default to text")

    for sync, color in ((True, "mono"), (False, "truecolor")):
        session = Session(video, extra=("--quality", "2", "--color", color),
                          env=plain_env, profile={"sixel": True, "sync": sync}, size=(80, 24))
        size, encoded = session.wait_sixel()
        assert size == (640, 384), size
        assert b"a=t," not in session.output
        assert (b"\x1b[?2026h" in session.output) == sync
        if shutil.which("sixel2png"):
            png = subprocess.run(["sixel2png"], input=encoded, capture_output=True, check=True).stdout
            assert png[:8] == b"\x89PNG\r\n\x1a\n"
            assert struct.unpack(">II", png[16:24]) == size
            rgb = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-frames:v", "1",
                                  "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"],
                                 input=png, capture_output=True, check=True).stdout
            assert len(rgb) == size[0] * size[1] * 3 and max(rgb) > 100
            assert rgb[0] == 0, "Letterbox was not black"
            neutral = all(r == g == b for r, g, b in zip(rgb[0::3], rgb[1::3], rgb[2::3]))
            assert neutral == (color == "mono"), "Sixel palette lost the selected color mode"
        else:
            print("SKIP: independent Sixel decoding (install libsixel-bin)")
        session.send(b" ")
        session.wait_sixel()
        # A completed old frame can still be queued in the PTY when resize is
        # requested. Retain one deliberately: the resize check must wait for a
        # complete frame with the new geometry, not the first frame received.
        session.resize(100, 32)
        size, encoded = session.wait_sixel(expected_size=(800, 512))
        assert size == (800, 512) and session.probes >= 2, (size, session.probes)
        if shutil.which("sixel2png"):
            png = subprocess.run(["sixel2png"], input=encoded, capture_output=True, check=True).stdout
            assert struct.unpack(">II", png[16:24]) == size, "Partial six-pixel band changed image size"
        session.send(b"?")
        session.wait_for("PLAYBACK HOTKEYS")
        session.send(b"?")
        session.wait_sixel()
        session.send(b"\x1b[B\x1b[B\x1b[B\x1b[B")
        session.wait_frame(30)
        assert b"\x1b[2J" in session.output, "Sixel image was not cleared on return to text"
        session.send(b"q")
        session.finish()
        assert b"\x1b[?80l" in session.output, "Original Sixel scrolling mode was not restored"
    print("PASS: Sixel decode, grayscale, letterboxing, resize, quality, help, cleanup, sync on/off")

    keys = subprocess.run([str(BINARY), "keys"], capture_output=True, check=True)
    assert b"PLAYBACK HOTKEYS" in keys.stdout and b"auto-fit" in keys.stdout
    assert b"\x1b[?1049h" not in keys.stdout
    print("PASS: hotkey command works without a video or an interactive terminal")

    exported_dir = directory / "exported"
    session = Session(video, extra=("--export-dir", str(exported_dir), "--width", "40", "--fps", "12"))
    session.wait_frame(25, 41)
    session.send(b" ")
    session.wait_frame(25, 41)
    session.send(b"c")  # Snapshot mono, then change the viewer after Ctrl-E.
    session.wait_frame(25, 41)
    session.send(b"\x05\x05")
    session.wait_for("Export already running")
    session.wait_for("Export [")
    session.send(b"c")
    session.wait_frame(25, 41)
    session.wait_for("Export saved:", timeout=15)
    saved_at = session.output.index(b"Export saved:")
    deadline = time.monotonic() + 5
    while b"\x1b[2J" not in session.output[saved_at:]:
        session.read()
        assert time.monotonic() < deadline, "Paused text view did not erase the finished progress bar"
    assert b"Export [" not in session.output[session.output.index(b"\x1b[2J", saved_at):]
    exports = list(exported_dir.glob("*.mp4"))
    assert len(exports) == 1, "Repeated Ctrl-E started duplicate exports"
    metadata = json.loads(subprocess.run(["ffprobe", "-v", "error", "-show_streams", "-show_format", "-of", "json", str(exports[0])], capture_output=True, check=True).stdout)
    assert abs(float(metadata["format"]["duration"]) - 9) < 0.15, "Export did not include the full video"
    assert any(s["codec_type"] == "audio" for s in metadata["streams"])
    decoded = subprocess.run(["ffmpeg", "-v", "error", "-i", str(exports[0]), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"], capture_output=True, check=True).stdout
    assert max(max(pixel) - min(pixel) for pixel in zip(decoded[0::3], decoded[1::3], decoded[2::3])) <= 6, "Viewer changes modified the export snapshot"
    assert session.process.poll() is None, "Exporter closed the player"
    session.send(b" ")
    session.wait_frame(25, 41)
    session.send(b"q")
    session.finish()
    assert b"\x1b[23;0t" in session.output, "Terminal title was not restored"
    print("PASS: Ctrl-E converts the full clip with audio and frozen settings while playback stays usable")

    def graphics_snapshot(session, renderer):
        if renderer == "kitty":
            header, rgb = session.wait_graphic()
            return (int(header[b"s"]), int(header[b"v"])), rgb
        size, encoded = session.wait_sixel()
        png = subprocess.run(["sixel2png"], input=encoded, capture_output=True, check=True).stdout
        rgb = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-frames:v", "1",
                              "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"],
                             input=png, capture_output=True, check=True).stdout
        return size, rgb

    for renderer in ("kitty", "sixel"):
        if renderer == "sixel" and not shutil.which("sixel2png"):
            print("SKIP: Sixel progress pixels (install libsixel-bin)")
            continue
        bar_dir = directory / f"progress-{renderer}"
        session = Session(video, extra=("--renderer", renderer, "--quality", "4", "--fps", "60",
                                       "--color", "mono", "--export-dir", str(bar_dir)),
                          size=(96, 27), pixels=(768, 432))
        graphics_snapshot(session, renderer)
        session.send(b" ")
        graphics_snapshot(session, renderer)
        # Help round-trip ensures the paused picture has settled before comparison.
        session.send(b"?")
        session.wait_for("PLAYBACK HOTKEYS")
        session.send(b"?")
        before_size, before = graphics_snapshot(session, renderer)
        session.send(b"\x05")
        session.wait_for("Export started")
        during_size, during = graphics_snapshot(session, renderer)
        assert before_size == during_size == (768, 432)
        bottom_row = 768 * (432 - 16) * 3
        assert during[:bottom_row] == before[:bottom_row], "Progress moved or changed the video above it"
        assert during[bottom_row:] != before[bottom_row:], "Progress was hidden behind the graphics image"
        session.send(b"\x18")
        session.wait_for("Export cancelled", timeout=10)
        marker = session.output.index(b"Export cancelled") + len(b"Export cancelled")
        session.output = session.output[marker:]
        after_size, after = graphics_snapshot(session, renderer)
        assert after_size == before_size and after == before, "Progress did not disappear from the paused image"
        assert not list(bar_dir.iterdir()), "Cancelled progress test leaked a partial export"
        session.send(b"q")
        session.finish()
    print("PASS: temporary progress overlays full-screen Kitty/Sixel; cancellation restores the exact paused image")

    for renderer in ("text", "kitty", "sixel"):
        if renderer == "sixel" and not shutil.which("sixel2png"):
            continue
        session = Session(video, extra=("--renderer", renderer, "--quality", "1" if renderer == "text" else "2",
                                       "--color", "mono", "--fps", "12"),
                          size=(96, 27), pixels=(768, 432))
        if renderer == "text":
            session.wait_frame(27)
        else:
            graphics_snapshot(session, renderer)
        session.send(b"h")
        session.wait_for("PLAYBACK HOTKEYS")
        if renderer == "text":
            deadline = time.monotonic() + 0.6
            while time.monotonic() < deadline:
                session.read()
            assert b"Space: pause/play" in session.output and b"b/B: brightness" in session.output
            middle = re.findall(rb"\x1b\[8;1H(.*?)(?=\x1b\[21;1H)", session.output, re.DOTALL)
            assert len(middle) >= 2 and len(set(middle)) > 1, "Video froze behind text help"
        else:
            session.output = b""
            (width, height), first = graphics_snapshot(session, renderer)
            deadline = time.monotonic() + 0.4
            while time.monotonic() < deadline:
                session.read()
            session.output = b""
            second_size, second = graphics_snapshot(session, renderer)
            assert second_size == (width, height) == (768, 432)
            top = width * 16 * 4 * 3
            bottom = width * (height - 16 * 4) * 3
            assert first[:top] == second[:top], "Top hotkeys moved with the picture"
            assert first[bottom:] == second[bottom:], "Bottom hotkeys moved with the picture"
            assert first[top:bottom] != second[top:bottom], "Video froze behind graphics help"
        session.send(b"?")
        session.wait_for("\x1b]2;ASCII Player\x1b\\")
        session.output = b""
        deadline = time.monotonic() + 0.2
        while time.monotonic() < deadline:
            session.read()
        assert b"PLAYBACK HOTKEYS" not in session.output, "Closed help stayed visible"
        session.send(b"q")
        session.finish()
    print("PASS: h / ? overlay hotkeys at both edges while text, Kitty and Sixel video keeps moving")

    cancelled_dir = directory / "cancelled"
    session = Session(video, extra=("--export-dir", str(cancelled_dir), "--quality", "4", "--fps", "60", "--renderer", "kitty"))
    session.wait_graphic()
    session.send(b"\x05")
    session.wait_for("Export started")
    deadline = time.monotonic() + 5
    while not any(p.stat().st_size > 0 for p in cancelled_dir.glob(".ascii-export-*.mp4")):
        session.read(0.01)
        assert time.monotonic() < deadline, "Encoder did not start writing a temporary file"
    session.send(b"\x18")
    session.wait_for("Export cancelled", timeout=10)
    assert not list(cancelled_dir.iterdir()), "Cancelled export left an MP4 or temporary file"
    assert session.process.poll() is None
    session.send(b"q")
    session.finish()
    print("PASS: Ctrl-X cancels an active MP4 conversion and cleans the partial file")

    failed_dir = directory / "failed-export"
    session = Session(video, extra=("--export-dir", str(failed_dir), "--font", str(directory / "missing-font.ttf")))
    session.wait_frame()
    session.send(b"\x05")
    session.wait_for("Export error:")
    error_at = session.output.index(b"Export error:")
    deadline = time.monotonic() + 5
    while b"\x1b[2J" not in session.output[error_at:]:
        session.read()
        assert time.monotonic() < deadline, "Export error left the progress bar on screen"
    assert session.process.poll() is None, "Export failure terminated playback"
    assert not list(failed_dir.iterdir()), "Failed export leaked a temporary file"
    session.send(b"q")
    session.finish()
    print("PASS: conversion failure is reported without closing the viewer")

    # A conversion is allowed to outlive the playback clock's EOF.
    eof_dir = directory / "export-after-eof"
    session = Session(video, extra=("--export-dir", str(eof_dir), "--quality", "4", "--fps", "60", "--renderer", "kitty"))
    session.wait_graphic()
    session.send(b"\x05")
    session.wait_for("Export started")
    session.send(b"\x1b[C")
    session.wait_graphic()
    session.send(b"\x1b[C")
    session.wait_graphic()
    session.finish(timeout=20)
    assert len(list(eof_dir.glob("*.mp4"))) == 1, "Playback EOF cancelled the active conversion"
    assert b"Export saved:" in session.output
    print("PASS: playback EOF waits for the complete MP4")

    for quit_action in ("ctrl-c", "sigterm"):
        session = Session(video)
        session.wait_frame()
        if quit_action == "ctrl-c":
            session.send(b"\x03")
        else:
            session.process.send_signal(signal.SIGTERM)
        session.finish()
        print(f"PASS: {quit_action} cleanup")

    for suffix in ("gif", "webm", "mkv", "mov", "avi"):
        path = directory / f"format-{suffix}.{suffix}"
        command = ["ffmpeg", "-v", "error", "-i", str(video), "-t", "1.2", "-an"]
        if suffix == "gif":
            command += ["-vf", "fps=10", "-loop", "0"]
        elif suffix == "webm":
            command += ["-c:v", "libvpx", "-deadline", "realtime", "-cpu-used", "8", "-threads", "1"]
        else:
            command += ["-c:v", "copy"]
        subprocess.run([*command, str(path)], check=True)
        session = Session(path)
        session.wait_frame()
        session.finish()
    print("PASS: animated GIF, WebM, MKV, MOV and AVI open and reach natural EOF")

    gif_dir = directory / "gif-export"
    session = Session(directory / "format-gif.gif", looping=True,
                      extra=("--export-dir", str(gif_dir), "--width", "40"))
    session.wait_for("ASCII Player | Loop 2")
    session.send(b" ")
    session.wait_frame(25, 41)
    session.send(b"0")
    session.wait_frame(25, 41)
    session.send(b"\x05")
    session.wait_for("Export saved:")
    exported_gif = next(gif_dir.glob("*.mp4"))
    metadata = json.loads(subprocess.run(
        ["ffprobe", "-v", "error", "-show_format", "-show_streams", "-of", "json", str(exported_gif)],
        capture_output=True, check=True).stdout)
    assert 1.1 <= float(metadata["format"]["duration"]) <= 1.4
    assert all(stream["codec_type"] != "audio" for stream in metadata["streams"])
    session.send(b"q")
    session.finish()
    print("PASS: GIF loops, pauses, seeks and exports one silent ASCII MP4 pass")

    for audio in (True, False):
        short = directory / f"short-{audio}.mp4"
        fixture(short, 1, audio)
        session = Session(short)
        session.wait_frame()
        session.finish()
        print(f"PASS: natural EOF (audio={audio})")

        session = Session(short, looping=True, extra=("--fps", "12"))
        session.wait_for("ASCII Player | Loop 2")
        session.output = b""
        session.wait_frame()
        session.wait_for("ASCII Player | Loop 3")
        session.send(b" ")
        session.wait_frame()
        # Drain both the frame already in flight at EOF and the paused redraw.
        deadline = time.monotonic() + 0.4
        while time.monotonic() < deadline:
            session.read(0.05)
        session.output = b""
        session.read(0.2)
        assert not session.output, "Looping ignored pause"
        if audio:
            session.send(b"\x05")
            session.wait_for("Export saved:")
            result = next((directory / "ascii-exports").glob("*.mp4"))
            metadata = json.loads(subprocess.run(
                ["ffprobe", "-v", "error", "-show_format", "-show_streams", "-of", "json", str(result)],
                capture_output=True, check=True).stdout)
            assert abs(float(metadata["format"]["duration"]) - 1) < 0.15
            assert any(s["codec_type"] == "audio" for s in metadata["streams"])
        session.send(b"?")
        session.wait_for("Loop: on")
        session.send(b"l")
        session.wait_for("Loop: off")
        session.send(b"? ")
        session.finish()
        print(f"PASS: default looping restarts both clocks; pause and l toggle work (audio={audio})")

    fake_bin = directory / "bin"
    fake_bin.mkdir()
    fake_ffmpeg = fake_bin / "ffmpeg"
    fake_ffmpeg.write_text("#!/bin/sh\necho 'synthetic decoder failure' >&2\nexit 12\n")
    fake_ffmpeg.chmod(0o755)
    session = Session(video, env={**plain_env, "PATH": str(fake_bin) + os.pathsep + os.environ["PATH"]})
    session.finish(expected=1)
    assert b"synthetic decoder failure" in session.output
    print("PASS: decoder failure restores terminal")

    for options in (("--brightness", "NaN"), ("--contrast", "inf"), ("--fps", "0"), ("--chars", "\x1b[2J"), ("--quality", "NaN"), ("--quality", "5")):
        result = subprocess.run([str(BINARY), str(video), *options], capture_output=True)
        assert result.returncode == 2, (options, result.stderr)
    print("PASS: invalid settings and control characters rejected")

print("All terminal smoke checks passed.")
