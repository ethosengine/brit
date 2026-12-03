"""Exercise one extracted Brit executable against two independent repositories."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def smoke(binary, root):
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    env.update(XDG_STATE_HOME=str(root / "state"), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def run(directory, *args):
        return subprocess.check_output(args, cwd=directory, env=env, text=True).strip()

    consumer, library = root / "consumer", root / "library"
    commits = set()
    for repo in (consumer, library):
        repo.mkdir()
        run(repo, "git", "init", "--quiet")
        run(repo, "git", "-c", "user.name=Smoke", "-c", "user.email=smoke@example.invalid",
            "commit", "--quiet", "--allow-empty", "-m", repo.name)
        commits.add(run(repo, "git", "rev-parse", "HEAD"))

    def pairs(repo):
        return json.loads(run(repo, binary, "peer", "status", "--json"))["pairs"]

    run(consumer, binary, "peer", "attach", library)
    for repo in (consumer, library):
        pair, = pairs(repo)
        members = pair["members"]
        assert len(members) == 2 and all(member["available"] for member in members), members
        assert {member["commit"] for member in members} == commits, members
    run(library, binary, "peer", "detach", consumer)
    for repo in (consumer, library):
        assert pairs(repo) == [], f"attachment still visible from {repo.name}"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="brit-packaged-peer-") as fixture:
        smoke(Path(sys.argv[1]).resolve(strict=True), Path(fixture).resolve())
