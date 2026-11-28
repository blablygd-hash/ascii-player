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
    def __init__(self, video, extra=(), env=None, size=(120, 40), pixels=(0, 0)):
        self.master, self.slave = pty.openpty()
        self.resize(*size, pixels=pixels)
        self.original = termios.tcgetattr(self.slave)
        self.process = subprocess.Popen(
            [str(BINARY), str(video), "--audio-output", "null", *extra],
            stdin=self.slave, stdout=self.slave, stderr=self.slave, env=env,
        )
        self.output = b""

    def resize(self, width, height, pixels=(0, 0)):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, *pixels))

    def read(self, timeout=0.05):
        if select.select([self.master], [], [], timeout)[0]:
            try:
                self.output += os.read(self.master, 65536)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise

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

    def wait_graphic(self, timeout=7):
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
                    if b"\x1b[?2026l" in self.output[match.end():]:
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
    session.send(b"c")
    session.wait_frame(25, 41)
    session.wait_for("Export saved:", timeout=15)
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

    for audio in (True, False):
        short = directory / f"short-{audio}.mp4"
        fixture(short, 1, audio)
        session = Session(short)
        session.wait_frame()
        session.finish()
        print(f"PASS: natural EOF (audio={audio})")

    fake_bin = directory / "bin"
    fake_bin.mkdir()
    fake_ffmpeg = fake_bin / "ffmpeg"
    fake_ffmpeg.write_text("#!/bin/sh\necho 'synthetic decoder failure' >&2\nexit 12\n")
    fake_ffmpeg.chmod(0o755)
    session = Session(video, env={**os.environ, "PATH": str(fake_bin) + os.pathsep + os.environ["PATH"]})
    session.finish(expected=1)
    assert b"synthetic decoder failure" in session.output
    print("PASS: decoder failure restores terminal")

    for options in (("--brightness", "NaN"), ("--contrast", "inf"), ("--fps", "0"), ("--chars", "\x1b[2J"), ("--quality", "NaN"), ("--quality", "5")):
        result = subprocess.run([str(BINARY), str(video), *options], capture_output=True)
        assert result.returncode == 2, (options, result.stderr)
    print("PASS: invalid settings and control characters rejected")

print("All terminal smoke checks passed.")
