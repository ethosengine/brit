"""Exercise the installed Linux Brit binary, offline in a 1 GiB no-swap cgroup."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


GIB = 1 << 30
MIB = 1 << 20


def git(root, *args):
    return subprocess.check_output(["git", "-C", root, *args], text=True).strip()


def journal_usage(root):
    buckets = {"payloads": 0, "transitions": 0, "recordsAndOther": 0}
    for directory, _, files in os.walk(root):
        for name in files:
            try:
                path = Path(directory) / name
                member = path.relative_to(root).parts[0]
                bucket = "recordsAndOther"
                if member.startswith("transition-"):
                    bucket = "transitions"
                elif member.startswith("payload-") and not member.startswith("payload-license-"):
                    bucket = "payloads"
                buckets[bucket] += path.lstat().st_size
            except FileNotFoundError:
                pass  # Atomic publication or cleanup raced the sample.
    return buckets


def qualify(binary, case, work, group):
    root = work / "repo"
    root.mkdir()
    git(root, "init", "-q", "-b", "topic")
    git(root, "config", "user.name", "Brit Qualification")
    git(root, "config", "user.email", "brit@example.invalid")
    (root / "base").write_text("base\n")
    git(root, "add", "base")
    git(root, "commit", "-qm", "base")
    git(root, "branch", "upstream")
    parts = 65 if case == "aggregate" else 1
    length = 16 * MIB if parts > 1 else GIB + 1
    for i in range(parts):
        # Different, compressible, fully written payloads keep CI storage bounded.
        block = hashlib.sha256(str(i).encode()).digest() * (MIB // 32)
        with (root / f"file-{i}").open("wb") as output:
            for _ in range(length // MIB):
                output.write(block)
            output.write(block[:length % MIB])
    git(root, "add", ".")
    git(root, "commit", "-qm", "large local work")
    git(root, "switch", "-q", "upstream")
    (root / "unrelated").write_text("upstream\n")
    git(root, "add", "unrelated")
    git(root, "commit", "-qm", "upstream")
    git(root, "switch", "-q", "topic")
    if case == "packed":
        git(root, "repack", "-ad")
        git(root, "prune-packed")
    # Git's actual replay provides the reference tree without a second checkout.
    git(root, "branch", "original")
    git(root, "rebase", "upstream")
    expected = git(root, "rev-parse", "HEAD^{tree}")
    git(root, "reset", "--hard", "original")
    peak = 0
    scratch_peak = 0
    breakdown = {}
    with subprocess.Popen([binary, "rebase", "upstream"], cwd=root) as process:
        while process.poll() is None:
            sample = journal_usage(root / ".git/brit-rebase")
            total = sum(sample.values())
            if total > peak:
                peak, breakdown = total, sample
            scratch_peak = max(scratch_peak, sum(sum(journal_usage(p).values()) for p in (root / ".git").glob(".brit-checkout-*")))
            time.sleep(0.25)
        if process.returncode:
            raise RuntimeError(f"{case} replay exited {process.returncode}, sampled journal peak {peak}")
    if git(root, "rev-parse", "HEAD^{tree}") != expected or git(root, "status", "--porcelain"):
        raise RuntimeError("replay tree or live checkout differs from Git")
    if case == "aggregate" and peak <= GIB:
        raise RuntimeError(f"aggregate fixture did not exercise a >1 GiB live journal: {peak}")
    retained = root / ".git/brit-rebase-retained"
    # Count unique file identities because multiple v2 entries can designate
    # identical bytes. st_blocks also reflects the allocated space on Linux.
    payloads = [p.stat() for p in retained.glob("*/*/[0-9]*")]
    physical = {(f.st_dev, f.st_ino): f for f in payloads}
    unique = sum(f.st_size for f in physical.values())
    logical = sum(f.st_size for f in payloads)
    if not payloads or unique < parts * length or unique > parts * length + 16 * MIB:
        raise RuntimeError(f"retained archive has {unique} unique bytes for {parts * length} bytes of content")
    print(json.dumps(dict(case=case, fixtureBytes=parts*length, tree=expected,
                          sampledJournalPeak=peak, atJournalPeak=breakdown,
                          retainedLogicalBytes=logical, retainedUniqueBytes=unique,
                          retainedAllocatedBytes=sum(f.st_blocks * 512 for f in physical.values()), sampledGitDirSpoolPeak=scratch_peak,
                          cgroupMemoryPeak=int((group / "memory.peak").read_text()))), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("case", choices=["aggregate", "loose", "packed"])
    args = parser.parse_args()
    group_path = next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines() if line.startswith("0::"))
    group = Path("/sys/fs/cgroup") / group_path.lstrip("/")
    if (group / "memory.max").read_text().strip() != str(GIB) or (group / "memory.swap.max").read_text().strip() != "0":
        raise RuntimeError("qualification requires memory.max=1 GiB and memory.swap.max=0")
    with tempfile.TemporaryDirectory(prefix="brit-large-replay-") as tmp:
        home = Path(tmp) / "home"
        home.mkdir()
        # Exercise the packaged binary without discovering developer launchers or
        # bootstrapping auxiliary tools through the host user's PATH.
        os.environ.update(HOME=str(home), XDG_CONFIG_HOME=str(home), PATH=os.defpath,
                          GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0")
        qualify(args.binary.resolve(), args.case, Path(tmp), group)
