"""Bootstrap Orb Desktop from a verified GitHub release on the SSH host."""
import hashlib
import json
import os
import platform
import re
import stat
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

BASE = "https://api.github.com/repos/builtbyorb/orb-desktop/releases"
LIMIT = 64 * 1024 * 1024


class GitHubRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if not newurl.startswith((
            "https://release-assets.githubusercontent.com/",
            "https://objects.githubusercontent.com/",
        )):
            raise RuntimeError("GitHub attempted an unexpected download redirect.")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def release_token():
    config = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    path = config / "orb-desktop" / "github-token"
    try:
        with path.open() as file:
            info = os.fstat(file.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077:
                raise RuntimeError("Orb Desktop release token must be a private file (chmod 600).")
            token = file.read(4096).strip()
    except FileNotFoundError:
        return None
    if not re.fullmatch(r"[A-Za-z0-9_]+", token):
        raise RuntimeError("Orb Desktop release token has an invalid format.")
    return token


def download(url, accept, token):
    request = urllib.request.Request(
        url, headers={"User-Agent": "orb-desktop-bootstrap", "Accept": accept}
    )
    if token:
        # urllib excludes unredirected headers from subsequent requests.
        request.add_unredirected_header("Authorization", "Bearer " + token)
    return urllib.request.build_opener(GitHubRedirects()).open(request, timeout=45)


def install():
    arch = {"x86_64": "x86_64", "aarch64": "aarch64"}.get(platform.machine())
    if platform.system() != "Linux" or not arch:
        raise RuntimeError("Orb Desktop supports x86_64 and ARM64 Linux hosts.")
    token = release_token()
    with download(BASE + "/latest", "application/vnd.github+json", token) as response:
        release = json.loads(response.read(2 * 1024 * 1024))
    name = "orb-desktop-linux-" + arch
    asset = next((item for item in release["assets"] if item.get("name") == name
                  and item.get("state") == "uploaded"), None)
    if not asset:
        raise RuntimeError("The release has no compatible Orb Desktop binary.")
    digest = asset.get("digest") or ""
    size = asset["size"]
    if not re.fullmatch(r"sha256:[a-fA-F0-9]{64}", digest) or not 0 < size <= LIMIT:
        raise RuntimeError("The Orb Desktop release asset could not be verified.")
    # Keep the staging file on the installation filesystem and under this account’s home.
    directory = Path.home() / ".local" / "bin"
    directory.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".orb-install-", dir=directory) as staging:
        binary = Path(staging) / "orb-desktop"
        hasher = hashlib.sha256()
        remaining = size
        with download(f"{BASE}/assets/{int(asset['id'])}", "application/octet-stream", token) as response:
            with binary.open("xb") as output:
                while remaining:
                    chunk = response.read(min(64 * 1024, remaining))
                    if not chunk:
                        raise RuntimeError("Incomplete Orb Desktop download.")
                    remaining -= len(chunk)
                    hasher.update(chunk)
                    output.write(chunk)
                if response.read(1) or hasher.hexdigest() != digest[7:].lower():
                    raise RuntimeError("Orb Desktop download failed verification.")
        binary.chmod(0o700)
        subprocess.run([binary, "--install"], check=True)


if __name__ == "__main__":
    try:
        install()
    except urllib.error.HTTPError as exc:
        if exc.code in (401, 403, 404):
            sys.exit("GitHub release access failed. For the private repo, configure a read-only release token on this host.")
        sys.exit(f"GitHub release request failed (HTTP {exc.code}).")
    except subprocess.CalledProcessError:
        sys.exit("Orb Desktop could not activate on this host.")
    except (OSError, RuntimeError, ValueError, KeyError, TypeError) as exc:
        sys.exit(str(exc))
