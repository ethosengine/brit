"""Write a reproducible release archive from Brit's flat staging directory."""

import gzip
import shutil
import sys
import tarfile
import zipfile
from pathlib import Path


def archive(root: Path, extension: str) -> None:
    members = [root, *sorted(root.iterdir(), key=lambda path: path.name)]
    if any(path.is_symlink() or not path.is_file() for path in members[1:]):
        raise ValueError("expected only regular files in release directory")

    # Derive permissions from the release layout, independent of host and umask.
    def mode(path: Path) -> int:
        return 0o755 if path == root or path.name.startswith("brit") else 0o644

    target = f"{root}.{extension}"
    if extension == "zip":
        with zipfile.ZipFile(target, "w") as output:
            for path in members:
                directory = path == root
                info = zipfile.ZipInfo(path.as_posix() + ("/" if directory else ""))
                info.create_system = 3
                info.external_attr = ((0o040000 if directory else 0o100000) | mode(path)) << 16
                if directory:
                    info.external_attr |= 0x10
                    output.writestr(info, b"")
                else:
                    info.compress_type = zipfile.ZIP_DEFLATED
                    with path.open("rb") as source, output.open(info, "w") as dest:
                        shutil.copyfileobj(source, dest)
    elif extension == "tar.gz":
        with open(target, "wb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0) as stream:
            with tarfile.open(fileobj=stream, mode="w", format=tarfile.USTAR_FORMAT) as output:
                for path in members:
                    info = tarfile.TarInfo(path.as_posix())
                    info.mode = mode(path)
                    if path == root:
                        info.type = tarfile.DIRTYPE
                        output.addfile(info)
                    else:
                        info.size = path.stat().st_size
                        with path.open("rb") as source:
                            output.addfile(info, source)
    else:
        raise ValueError(f"unsupported archive extension: {extension}")


if __name__ == "__main__":
    archive(Path(sys.argv[1]), sys.argv[2])
