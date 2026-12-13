"""Independent on-server Freedesktop receipt and restore oracle."""

from __future__ import annotations

import datetime as dt
import os
import stat
import subprocess
import sys
import urllib.parse
from pathlib import Path

HOME = Path("/home/tfm")
DATA = HOME / ".local/share"
STAGING = HOME / "suite/staging"
VOLUME = Path("/dev") / "shm"
TARGET = b"../missing-trash-target"
MAX_DATE_DRIFT = dt.timedelta(minutes=3)


def _require(detail: object, *, condition: bool) -> None:
    if not condition:
        raise AssertionError(detail)


def _location(case: str) -> tuple[Path, Path, bytes]:
    if case == "home":
        source = STAGING / "trash-home/home-link %"
        return source, DATA / "Trash", os.fsencode(source)
    if case == "volume":
        source = VOLUME / "tfm-same-host/trash-volume/volume-link %"
        store = VOLUME / f".Trash-{os.getuid()}"
        return source, store, os.fsencode(source.relative_to(VOLUME))
    raise ValueError(case)


def _link_identity(path: Path) -> str:
    attrs = path.lstat()
    _require(f"Not a symbolic link: {path}", condition=stat.S_ISLNK(attrs.st_mode))
    _require(
        f"Changed link target: {path}", condition=os.fsencode(path.readlink()) == TARGET
    )
    return f"{attrs.st_dev}:{attrs.st_ino}"


def _receipt(store: Path, original: bytes) -> Path:
    for directory in (store, store / "info", store / "files"):
        attrs = directory.lstat()
        _require(directory, condition=stat.S_ISDIR(attrs.st_mode))
        _require(directory, condition=stat.S_IMODE(attrs.st_mode) == stat.S_IRWXU)
        _require(directory, condition=attrs.st_uid == os.getuid())
    (info,) = (store / "info").iterdir()
    (payload,) = (store / "files").iterdir()
    _require((info, payload), condition=info.name == payload.name + ".trashinfo")
    _require(info, condition=stat.S_ISREG(info.lstat().st_mode))
    header, path, deleted = info.read_bytes().splitlines()
    _require(header, condition=header == b"[Trash Info]")
    _require(path, condition=path.startswith(b"Path=") and b"%20%25" in path)
    _require(path, condition=urllib.parse.unquote_to_bytes(path[5:]) == original)
    _require(deleted, condition=deleted.startswith(b"DeletionDate="))
    stamp = dt.datetime.strptime(
        deleted[13:].decode("ascii"), "%Y-%m-%dT%H:%M:%S"
    ).replace(tzinfo=dt.timezone.utc)
    _require(
        stamp, condition=abs(dt.datetime.now(dt.timezone.utc) - stamp) < MAX_DATE_DRIFT
    )
    return payload


def _restore(source: Path, store: Path, original: bytes) -> str:
    _require(
        f"Original name still occupied: {source}", condition=not os.path.lexists(source)
    )
    identity = _link_identity(_receipt(store, original))
    result = subprocess.run(
        ["/usr/bin/trash-restore", "--trash-dir", ".", "/"],
        input="0\n",
        cwd=store,
        env={
            "HOME": str(HOME),
            "XDG_DATA_HOME": str(DATA),
            "PATH": "/usr/bin:/bin",
            "TZ": "UTC",
        },
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    _require((result.stdout, result.stderr), condition=result.returncode == 0)
    _require(result.stdout, condition=str(source) in result.stdout)
    _require(source, condition=_link_identity(source) == identity)
    _require(
        f"Payload retained in {store}", condition=not any((store / "files").iterdir())
    )
    _require(
        f"Receipt retained in {store}", condition=not any((store / "info").iterdir())
    )
    return identity


def _main() -> None:
    action, case = sys.argv[1:]
    _require(
        "Run the oracle as the unprivileged fixture user", condition=os.getuid() != 0
    )
    _require(
        "Fixture home belongs to another user",
        condition=HOME.stat().st_uid == os.getuid(),
    )
    source, store, original = _location(case)
    if action == "identity":
        identity = _link_identity(source)
    elif action == "restore":
        identity = _restore(source, store, original)
    else:
        raise ValueError(action)
    sys.stdout.write(identity + "\n")


if __name__ == "__main__":
    _main()
