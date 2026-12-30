"""Pin native binaries into an explicit lock.

Offline: --directory contains GitHub's release.json and all downloaded assets.
Local delivery (ADR-80 rule 2): with --built OWNER/REPO the directory holds the files that
this machine built from --source for its own target, and no release.json. The pins name the
address that a prerelease of them would have; the account record of local copies says where
they lie. The pins of the other targets stay; the console pin file names this target alone.
Online: --repo OWNER/REPO --tag native-<12-char SHA> uses read-only gh operations.
Use --cli-pin config/cli-native-artifacts.json for a release that includes mir.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlsplit

from mir.core.capabilities.native import host_target, validate_artifacts

MAC_TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin")
CONSOLE_TARGETS = (*MAC_TARGETS, "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
TARGETS = (*CONSOLE_TARGETS, "x86_64-pc-windows-msvc")
BINARIES = {
    "handoff-packet": "mir-lifecycle-hooks",
    "runtime-continuity": "mir-lifecycle-hooks",
    "bootstrap-gate": "mir-lifecycle-hooks",
    "runtime-verify": "mir-lifecycle-hooks",
    "executor-query": "mir-lifecycle-hooks",
    "delegation-gate": "mir-lifecycle-hooks",
    "project-hooks": "mir-lifecycle-hooks",
    "mir-init": "mir-lifecycle-hooks",
    "guard-launcher": "mir-lifecycle-hooks",
    "mir-mcp": "mir-mcp",
}


def filename(name: str, target: str) -> str:
    return f"{name}-{target}" + (".exe" if target.endswith("windows-msvc") else "")


def path_identity(path: Path) -> tuple[int, int] | None:
    try:
        info = path.stat()
    except FileNotFoundError:
        return None
    return info.st_dev, info.st_ino


def built_release(directory: Path, source: str, repository: str) -> dict:
    """The record that a prerelease of these files would have."""
    tag = f"native-{source[:12]}"
    base = f"https://github.com/{repository}/releases/download/{tag}"
    return {"tag_name": tag, "target_commitish": source, "prerelease": True, "assets": [
        {"name": path.name, "size": path.stat().st_size,
         "browser_download_url": f"{base}/{path.name}"}
        for path in sorted(directory.iterdir())
    ]}


def pin_release(
    directory: Path, lock_path: Path, source: str, cli_pin: Path | None = None,
    mac_only: bool = False, built: str | None = None,
) -> None:
    """Validate the full release or Mac cohort before writing native pins."""
    if mac_only and cli_pin is None:
        raise ValueError("--mac-only requires --cli-pin")
    lock_path = lock_path.resolve()
    if cli_pin is not None:
        cli_pin = cli_pin.resolve()
        if (
            cli_pin.name == "capability-lock.json" or cli_pin == lock_path
            or (cli_pin.exists() and lock_path.exists() and cli_pin.samefile(lock_path))
        ):
            raise ValueError("--cli-pin must be separate from the capability lock")
    # A rerun needs the same release input, so no output may land inside it.
    release_dir = directory.resolve()
    release_identity = path_identity(release_dir)
    output_identities = {}
    for output in (lock_path, cli_pin):
        if output is None:
            continue
        if output.is_relative_to(release_dir) or (
            release_identity is not None
            and any(path_identity(parent) == release_identity for parent in output.parents)
        ):
            raise ValueError(f"output must be outside the release directory: {output}")
        if (identity := path_identity(output)) is not None:
            output_identities[identity] = output

    def refuse_input_alias(path: Path) -> None:
        if (output := output_identities.get(path_identity(path))) is not None:
            raise ValueError(f"output must be outside the release directory: {output}")

    release_path = directory / "release.json"
    refuse_input_alias(release_path)
    if built is None:
        release = json.loads(release_path.read_text(encoding="utf-8"))
    elif release_path.exists():
        raise ValueError("--built is for files of this machine, not for a downloaded release")
    else:
        release = built_release(directory, source, built)
    tag = release.get("tag_name", "")
    if re.fullmatch(r"native-[0-9a-f]{12}", tag) is None or release.get("prerelease") is not True:
        raise ValueError("expected a native-<12-char SHA> prerelease")
    # The source is the commit the bind pins; the lock's own source.commit still names the
    # previously recorded provider at bind time, so it cannot serve as the reference.
    if (
        re.fullmatch(r"[0-9a-f]{40}", source) is None
        or tag != f"native-{source[:12]}"
        or release.get("target_commitish") != source
    ):
        raise ValueError("release was not built from the given source commit")
    targets = (host_target(),) if built else MAC_TARGETS if mac_only else TARGETS
    names_by_target = {
        target: (*BINARIES, "mir") if cli_pin and target in CONSOLE_TARGETS else tuple(BINARIES)
        for target in targets
    }
    expected = {filename(name, target) for target in targets for name in names_by_target[target]}
    expected.update(f"SHA256-{target}.txt" for target in targets)
    assets = {}
    bases = set()
    for asset in release["assets"]:
        name = asset["name"]
        if name not in expected or name in assets:
            raise ValueError("unexpected or duplicate release asset")
        url = asset["browser_download_url"]
        parsed = urlsplit(url)
        if (
            parsed.scheme != "https" or parsed.netloc != "github.com"
            or parsed.query or parsed.fragment
            or re.fullmatch(
                rf"/[^/]+/[^/]+/releases/download/{re.escape(tag)}/{re.escape(name)}",
                parsed.path,
            ) is None
        ):
            raise ValueError("expected HTTPS GitHub release asset URL")
        bases.add(url.rsplit("/", 1)[0])
        path = directory / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"missing or linked asset: {name}")
        refuse_input_alias(path)
        data = path.read_bytes()
        if type(asset["size"]) is not int or asset["size"] <= 0 or len(data) != asset["size"]:
            raise ValueError(f"asset size mismatch: {name}")
        assets[name] = (asset, data)
    if set(assets) != expected or len(bases) != 1:
        raise ValueError("incomplete release or mixed release URLs")
    records = {name: {"plugin": BINARIES[name], "install_path": f"bin/{name}", "targets": {}}
               for name in BINARIES}
    console_targets = {}
    for target, names in names_by_target.items():
        lines = assets[f"SHA256-{target}.txt"][1].decode("ascii").splitlines()
        checksums = {}
        for line in lines:
            match = re.fullmatch(r"([0-9a-f]{64}) [ *](\S+)", line)
            if match is None or match[2] in checksums:
                raise ValueError("invalid or duplicate checksum line")
            checksums[match[2]] = match[1]
        if set(checksums) != {filename(name, target) for name in names}:
            raise ValueError("checksum file must name exactly all target binaries")
        for name in names:
            asset_name = filename(name, target)
            asset, data = assets[asset_name]
            digest = hashlib.sha256(data).hexdigest()
            if digest != checksums[asset_name]:
                raise ValueError(f"SHA256 mismatch: {asset_name}")
            pins = console_targets if name == "mir" else records[name]["targets"]
            pins[target] = {
                "url": asset["browser_download_url"], "sha256": digest, "size": len(data),
            }
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    existing = lock.get("native_artifacts", {})
    if mac_only or built:
        for name, record in records.items():
            record["targets"] = {**existing.get(name, {}).get("targets", {}), **record["targets"]}
    if console_targets:
        kept = existing.get("mir", {}).get("targets", {}) if mac_only or built else {}
        records["mir"] = {
            "plugin": "mir-lifecycle-hooks",
            "install_path": "bin/mir",
            "targets": {**kept, **console_targets},
        }
    merged = {**existing, **records}
    validate_artifacts(merged, lock["plugins"], portable=True)
    outputs = {}
    if cli_pin is not None:
        # `installer`: this console installs without Python, so the package starts it for
        # `mir capability` (src/mir/cli/_console.py). The pins of earlier releases lack it.
        console = {"source_commit": source, "installer": True, "targets": console_targets}
        outputs[cli_pin] = json.dumps(console, indent=2) + "\n"
    lock["native_artifacts"] = merged
    outputs[lock_path] = json.dumps(lock, indent=2) + "\n"
    publish_outputs(outputs, lock_path, cli_pin)


def publish_outputs(outputs: dict[Path, str], lock_path: Path, cli_pin: Path | None) -> None:
    modes = {}
    for path in outputs:
        parent = path.parent
        if not parent.is_dir() or not parent.stat().st_mode & 0o222 or not os.access(
            parent, os.W_OK | os.X_OK,
        ):
            raise PermissionError(f"destination directory is not writable: {parent}")
        if path.exists():
            mode = path.stat().st_mode
            if not stat.S_ISREG(mode) or not mode & 0o222 or not os.access(path, os.W_OK):
                raise PermissionError(f"destination file is not writable: {path}")
            modes[path] = stat.S_IMODE(mode)

    staged = {}
    try:
        for path, payload in outputs.items():
            with tempfile.NamedTemporaryFile(
                mode="w", encoding="utf-8", dir=path.parent, delete=False,
            ) as handle:
                temporary = Path(handle.name)
                staged[path] = temporary
                handle.write(payload)
                handle.flush()
                if path in modes:
                    temporary.chmod(modes[path])
                os.fsync(handle.fileno())
        if cli_pin is not None:
            os.replace(staged[cli_pin], cli_pin)
            del staged[cli_pin]
        try:
            os.replace(staged[lock_path], lock_path)
        except OSError as exc:
            if cli_pin is None:
                raise
            raise OSError(
                f"updated {cli_pin} but could not replace {lock_path}: {exc}; "
                "rerun the same command to converge"
            ) from exc
        del staged[lock_path]
    finally:
        leftovers = []
        for temporary in staged.values():
            # Preserve the publish error; only name what cleanup could not remove.
            try:
                temporary.unlink()
            except FileNotFoundError:
                pass
            except OSError:
                leftovers.append(str(temporary))
        if leftovers:
            print("could not remove temporary file(s): " + ", ".join(leftovers), file=sys.stderr)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--directory", type=Path)
    source.add_argument("--repo", help="GitHub OWNER/REPO")
    parser.add_argument("--tag")
    parser.add_argument("--lock", required=True, type=Path, help="explicit capability-lock.json")
    parser.add_argument("--cli-pin", type=Path, help="write config/cli-native-artifacts.json")
    parser.add_argument("--mac-only", action="store_true", help="validate only the Darwin cohort")
    parser.add_argument("--source", required=True, help="40-char source commit of the prerelease")
    parser.add_argument("--built", metavar="OWNER/REPO",
                        help="--directory holds files that this machine built for its own target")
    args = parser.parse_args(argv)
    if args.built and (
        args.repo or args.mac_only or not re.fullmatch(r"[\w.-]+/[\w.-]+", args.built)
    ):
        parser.error("--built OWNER/REPO goes with --directory and without --mac-only")
    try:
        if args.directory:
            if args.tag:
                parser.error("--tag is only used with --repo")
            pin_release(
                args.directory, args.lock, args.source, args.cli_pin, args.mac_only, args.built,
            )
        else:
            if not re.fullmatch(r"[\w.-]+/[\w.-]+", args.repo) or not re.fullmatch(
                r"native-[0-9a-f]{12}", args.tag or ""
            ):
                parser.error("--repo OWNER/REPO requires --tag native-<12-char SHA>")
            with tempfile.TemporaryDirectory(prefix="native-release-") as temporary:
                directory = Path(temporary)
                result = subprocess.run(
                    ["gh", "api", "--method", "GET",
                     f"repos/{args.repo}/releases/tags/{args.tag}"],
                    check=True, capture_output=True,
                )
                (directory / "release.json").write_bytes(result.stdout)
                names = (*BINARIES, "mir") if args.cli_pin else BINARIES
                subprocess.run(
                    ["gh", "release", "download", args.tag, "--repo", args.repo,
                     "--dir", str(directory),
                     *(part for name in names for part in ("--pattern", f"{name}-*")),
                     "--pattern", "SHA256-*"],
                    check=True,
                )
                pin_release(directory, args.lock, args.source, args.cli_pin, args.mac_only)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"native release: {exc}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
