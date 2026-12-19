#!/usr/bin/env python3
"""Single-source-of-truth version manager for UTool (MAJOR.MINOR.BUILD.PATCH)."""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Optional

STRICT_RE = re.compile(r"^[vV]?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
COMPAT_RE = re.compile(r"^[vV]?(\d+)(?:\.(\d+))?(?:\.(\d+))?(?:\.(\d+))?$")
MAX_PART = 65535
VALID_BUMPS = ("major", "minor", "build", "patch")


@dataclass(frozen=True, order=True)
class Version:
    major: int
    minor: int
    build: int
    patch: int

    def __str__(self) -> str:
        return f"{self.major}.{self.minor}.{self.build}.{self.patch}"

    @property
    def tag(self) -> str:
        return f"v{self}"

    @property
    def cargo_semver(self) -> str:
        base = f"{self.major}.{self.minor}.{self.build}"
        return base if self.patch == 0 else f"{base}+{self.patch}"


def parse_strict(raw: str) -> Version:
    text = (raw or "").strip()
    m = STRICT_RE.match(text)
    if not m:
        raise ValueError(
            f"Invalid 4-component version '{raw}'. Expected MAJOR.MINOR.BUILD.PATCH without leading zeros or suffixes."
        )
    parts = [int(g) for g in m.groups()]
    for val in parts:
        if val < 0 or val > MAX_PART:
            raise ValueError(f"Version component {val} out of range 0..{MAX_PART} in '{raw}'.")
    return Version(*parts)


def parse_legacy_or_strict(raw: str) -> Optional[Version]:
    text = (raw or "").strip()
    if not text:
        return None
    m = COMPAT_RE.match(text)
    if not m:
        return None
    parts = [int(g) if g is not None else 0 for g in m.groups()]
    if any(val < 0 or val > MAX_PART for val in parts):
        return None
    return Version(*parts)


def compute_next(base: Version, bump: str) -> Version:
    mode = (bump or "").strip().lower()
    if mode == "patch":
        return Version(base.major, base.minor, base.build, base.patch + 1)
    if mode == "build":
        return Version(base.major, base.minor, base.build + 1, 0)
    if mode == "minor":
        return Version(base.major, base.minor + 1, base.build + 1, 0)
    if mode == "major":
        return Version(base.major + 1, 0, base.build + 1, 0)
    raise ValueError(f"Unknown bump type '{bump}'. Expected one of: {', '.join(VALID_BUMPS)}.")


def _validate_explicit_against_existing(
    ver: Version,
    existing_tags_lower: set[str],
    latest_4part: Optional[Version],
    latest_any: Optional[Version],
) -> None:
    if ver.tag.lower() in existing_tags_lower:
        raise ValueError(f"Release tag '{ver.tag}' already exists. Releases are immutable.")
    if latest_any is not None and ver <= latest_any:
        raise ValueError(f"Version '{ver}' must be strictly greater than latest existing version '{latest_any}'.")
    if latest_4part is not None:
        if ver.build < latest_4part.build:
            raise ValueError(
                f"BUILD component must not decrease: '{ver}' (latest is '{latest_4part}')."
            )
        if (ver.major, ver.minor) > (latest_4part.major, latest_4part.minor):
            if ver.build <= latest_4part.build:
                raise ValueError(
                    f"MAJOR/MINOR bump '{ver}' must increment BUILD above {latest_4part.build}."
                )
            if ver.patch != 0:
                raise ValueError(
                    f"MAJOR/MINOR bump '{ver}' must reset PATCH to 0."
                )
        elif ver.build > latest_4part.build and ver.patch != 0:
            raise ValueError(f"BUILD bump '{ver}' must reset PATCH to 0.")


def resolve_release_version(
    bump: str = "patch",
    explicit: str = "",
    tag_ref: str = "",
    existing_tags: Iterable[str] = (),
    repo_version_file: Optional[Path] = None,
) -> Version:
    tag_list = [t.strip() for t in existing_tags if t and t.strip()]
    existing_lower = {t.lower() for t in tag_list}

    strict_versions: list[Version] = []
    any_versions: list[Version] = []
    for raw_tag in tag_list:
        try:
            strict_versions.append(parse_strict(raw_tag))
        except ValueError:
            pass
        parsed_any = parse_legacy_or_strict(raw_tag)
        if parsed_any is not None:
            any_versions.append(parsed_any)

    latest_4part = max(strict_versions) if strict_versions else None
    latest_any = max(any_versions) if any_versions else None

    override_raw = (tag_ref or "").strip() or (explicit or "").strip()
    if override_raw:
        ver = parse_strict(override_raw)
        _validate_explicit_against_existing(ver, existing_lower, latest_4part, latest_any)
        return ver

    if latest_4part is not None:
        candidate = compute_next(latest_4part, bump)
    else:
        if repo_version_file is not None and repo_version_file.is_file():
            seed = parse_strict(repo_version_file.read_text(encoding="utf-8"))
        else:
            seed = Version(1, 0, 100, 0)
        candidate = seed
        if candidate.tag.lower() in existing_lower:
            candidate = compute_next(candidate, bump)
        if latest_any is not None and candidate <= latest_any:
            raise ValueError(
                f"Initial 4-part version '{candidate}' must be greater than legacy tag '{latest_any}'."
            )

    if candidate.tag.lower() in existing_lower:
        raise ValueError(f"Resolved version tag '{candidate.tag}' already exists.")
    return candidate


def _replace_xml_tag(text: str, tag: str, value: str) -> str:
    pattern = re.compile(rf"<{tag}>.*?</{tag}>")
    replacement = f"<{tag}>{value}</{tag}>"
    if pattern.search(text):
        return pattern.sub(replacement, text, count=1)
    return text


def sync_project_files(ver: Version, repo_root: Path) -> list[str]:
    changed: list[str] = []
    ver_str = str(ver)

    version_file = repo_root / "VERSION"
    version_file.write_text(f"{ver_str}\n", encoding="utf-8", newline="\n")
    changed.append(str(version_file))

    cargo_toml = repo_root / "utool-rs" / "Cargo.toml"
    if cargo_toml.is_file():
        raw = cargo_toml.read_text(encoding="utf-8")
        patched, count = re.subn(
            r'(?m)^(\[package\][\s\S]*?^version\s*=\s*)"[^"]+"',
            rf'\1"{ver.cargo_semver}"',
            raw,
            count=1,
        )
        if count != 1:
            raise RuntimeError("Could not locate [package] version in utool-rs/Cargo.toml")
        cargo_toml.write_text(patched, encoding="utf-8", newline="\n")
        changed.append(str(cargo_toml))

    wpf_csproj = repo_root / "GeneralApp.Wpf" / "GeneralApp.Wpf.csproj"
    if wpf_csproj.is_file():
        raw = wpf_csproj.read_text(encoding="utf-8")
        for tag in ("Version", "AssemblyVersion", "FileVersion", "InformationalVersion"):
            raw = _replace_xml_tag(raw, tag, ver_str)
        wpf_csproj.write_text(raw, encoding="utf-8")
        changed.append(str(wpf_csproj))

    updater_csproj = repo_root / "GeneralApp.Updater" / "GeneralApp.Updater.csproj"
    if updater_csproj.is_file():
        raw = updater_csproj.read_text(encoding="utf-8")
        for tag in ("Version", "AssemblyVersion", "FileVersion", "InformationalVersion"):
            raw = _replace_xml_tag(raw, tag, ver_str)
        updater_csproj.write_text(raw, encoding="utf-8")
        changed.append(str(updater_csproj))

    return changed


def _load_tags_file(path: Optional[str]) -> list[str]:
    if not path:
        return []
    p = Path(path)
    if not p.is_file():
        return []
    data = json.loads(p.read_text(encoding="utf-8"))
    if not isinstance(data, list):
        raise ValueError("existing-tags-file must contain a JSON array of strings")
    return [str(item) for item in data]


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="UTool version tool (MAJOR.MINOR.BUILD.PATCH)")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_cur = sub.add_parser("current", help="Print version from VERSION file")
    p_cur.add_argument("--root", default=str(Path(__file__).resolve().parent.parent))

    p_res = sub.add_parser("resolve", help="Compute and validate next release version")
    p_res.add_argument("--bump", default="patch", choices=VALID_BUMPS)
    p_res.add_argument("--explicit", default="")
    p_res.add_argument("--tag", default="")
    p_res.add_argument("--existing-tags-file", default="")
    p_res.add_argument("--root", default=str(Path(__file__).resolve().parent.parent))
    p_res.add_argument("--github-output", default="")

    p_sync = sub.add_parser("sync", help="Synchronize VERSION into Cargo and .NET project files")
    p_sync.add_argument("--version", required=True)
    p_sync.add_argument("--root", default=str(Path(__file__).resolve().parent.parent))

    args = parser.parse_args(argv)
    repo_root = Path(args.root).resolve()

    if args.cmd == "current":
        ver = parse_strict((repo_root / "VERSION").read_text(encoding="utf-8"))
        print(ver)
        return 0

    if args.cmd == "resolve":
        tags = _load_tags_file(args.existing_tags_file)
        ver = resolve_release_version(
            bump=args.bump,
            explicit=args.explicit,
            tag_ref=args.tag,
            existing_tags=tags,
            repo_version_file=repo_root / "VERSION",
        )
        lines = [
            f"version={ver}",
            f"tag={ver.tag}",
            f"cargo_version={ver.cargo_semver}",
        ]
        if args.github_output:
            out_path = Path(args.github_output)
            with out_path.open("a", encoding="utf-8", newline="\n") as fh:
                for line in lines:
                    fh.write(line + "\n")
        for line in lines:
            print(line)
        return 0

    if args.cmd == "sync":
        ver = parse_strict(args.version)
        sync_project_files(ver, repo_root)
        print(ver)
        return 0

    return 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        sys.exit(1)
