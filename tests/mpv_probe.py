"""Headless mpv clock sampler for the opt-in Rust loopback integration test."""

import ctypes as c
import os
import sys
import time
from itertools import pairwise
from pathlib import Path
from urllib.parse import urlsplit


def playback(url: str, window: int, fps: int) -> None:
    target = urlsplit(url)
    if target.scheme != "http" or target.hostname != "127.0.0.1" or target.port in (None, 7000):
        raise ValueError("Expected the fixture's ephemeral loopback server")
    folder = Path(os.environ["LOCALAPPDATA"]) / "Programs" / "Stremio"
    with os.add_dll_directory(str(folder)):
        lib = c.CDLL(str(folder / "libmpv-2.dll"))

        def bind(name, result, *args):
            method = getattr(lib, "mpv_" + name)
            method.restype = result
            method.argtypes = list(args)
            return method

        ptr = c.c_void_p
        string = c.c_char_p
        create = bind("create", ptr)
        set_option = bind("set_option_string", c.c_int, ptr, string, string)
        initialize = bind("initialize", c.c_int, ptr)
        command = bind("command", c.c_int, ptr, c.POINTER(string))
        get = bind("get_property_string", ptr, ptr, string)
        free = bind("free", None, ptr)
        destroy = bind("terminate_destroy", None, ptr)
        ctx = create()
        if not ctx:
            raise RuntimeError("Could not create isolated mpv instance")

        def prop(key):
            raw = get(ctx, key)
            if raw:
                try:
                    return c.string_at(raw).decode()
                finally:
                    free(raw)
            return None

        try:
            for key, value in [(b"vo", b"null"), (b"ao", b"null"), (b"config", b"no"),
                               (b"terminal", b"no"), (b"ytdl", b"no")]:
                if set_option(ctx, key, value) < 0:
                    raise RuntimeError(f"Cannot set {key!r}")
            if initialize(ctx) < 0 or command(ctx, (string * 3)(b"loadfile", url.encode(), None)) < 0:
                raise RuntimeError("Could not start isolated mpv playback")
            print(prop(b"mpv-version"))
            # Use real-time sampling once per frame. Allow one window to load
            # and one window to play. The injected cut is after the first three clips.
            start = time.monotonic()
            samples = []
            while time.monotonic() - start < 2 * window:
                value = prop(b"time-pos")
                now = time.monotonic()
                if value is not None:
                    samples.append((now, float(value)))
                    if now - samples[0][0] >= window:
                        break
                time.sleep(1 / fps)

            if not samples or samples[-1][0] - samples[0][0] < window:
                raise RuntimeError("mpv never played a complete fixture window")
            if prop(b"width") != "192" or prop(b"audio-codec-name") != "aac":
                raise RuntimeError("mpv did not retain both audio and video")
            positions = [pos for _, pos in samples]
            drift = [(p - positions[0]) - (t - samples[0][0]) for t, p in samples]
            print(f"{len(samples)} samples, {positions[0]:.3f} to {positions[-1]:.3f} seconds, "
                  f"clock error {min(drift):.3f} to {max(drift):.3f} seconds")
            if any(after < before for before, after in pairwise(positions)):
                raise RuntimeError("Playback clock reversed")
            # Every segment in this fixture is one second. A full segment of
            # extra progress or lost time would indicate a jump or long stall.
            if max(map(abs, drift)) >= 1:
                raise RuntimeError("Playback clock deviated by at least one segment")
        finally:
            destroy(ctx)


if __name__ == "__main__":
    playback(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]))
