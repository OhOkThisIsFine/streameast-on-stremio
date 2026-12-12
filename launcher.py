"""Run the loopback add-on for the lifetime of Stremio Desktop on Windows."""

import ctypes
import errno
import subprocess
import sys
from pathlib import Path
from threading import Thread


def start(executable: Path) -> subprocess.Popen:
    return subprocess.Popen([str(executable)], cwd=executable.parent)


def wait_for_instance(executable: Path) -> None:
    # A second launch may hand off to a copy that was already in the tray.
    import psutil

    for process in psutil.process_iter(["name"]):
        if process.info["name"] != executable.name:
            continue
        try:
            if Path(process.exe()) == executable:
                process.wait()
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            continue


def launch(executable: Path, port: int = 7000) -> None:
    try:
        from addon import make_server

        server = make_server(port)
    except Exception as error:
        # Stremio itself must still open if the helper is unavailable.
        start(executable)
        if isinstance(error, OSError) and error.errno == errno.EADDRINUSE:
            return  # Reopening Stremio must leave the existing server alone.
        raise

    with server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            start(executable).wait()
            wait_for_instance(executable)
        finally:
            server.shutdown()


if __name__ == "__main__":
    try:
        launch(Path(sys.argv[1]))
    except Exception as error:
        ctypes.windll.user32.MessageBoxW(0, str(error), "StreamEast launcher", 0)
        raise
