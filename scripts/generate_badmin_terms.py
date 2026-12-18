import argparse
import lzma
import os
import re
from pathlib import Path


OUTPUT = Path(__file__).resolve().parents[1] / "GeneralApp.Injector.Native" / "badmin_terms.generated.h"
TERM = re.compile(
    r"term\.Add\s*\(\s*(['\"])((?:\\.|(?!\1).)*?)\1\s*,\s*(['\"])((?:\\.|(?!\3).)*?)\3\s*\)",
    re.DOTALL,
)


def lua_unescape(value: str) -> str:
    return (value.replace(r"\n", "\n").replace(r"\r", "\r").replace(r"\t", "\t")
            .replace(r"\'", "'").replace(r'\"', '"').replace(r"\\", "\\"))


def c_bytes(value: str) -> str:
    return '"' + "".join(f"\\x{byte:02x}" for byte in value.encode("utf-8")) + '"'


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--cache",
        default=os.environ.get("GMOD_LUA_CACHE"),
        help="Path to garrysmod/cache/lua (or set GMOD_LUA_CACHE).",
    )
    args = parser.parse_args()
    if not args.cache:
        parser.error("--cache or GMOD_LUA_CACHE is required")
    cache = Path(args.cache)

    terms: dict[str, tuple[bool, float, str]] = {}
    for path in cache.glob("*.lua"):
        try:
            source = lzma.decompress(path.read_bytes()[32:], format=lzma.FORMAT_ALONE).decode("utf-8", "replace")
        except (lzma.LZMAError, OSError):
            continue
        for match in TERM.finditer(source):
            name, message = match.group(2), lua_unescape(match.group(4))
            has_cyrillic = any("а" <= char.lower() <= "я" or char.lower() == "ё" for char in message)
            candidate = (has_cyrillic, path.stat().st_mtime, message)
            if name not in terms or candidate[:2] > terms[name][:2]:
                terms[name] = candidate

    lines = [
        "#pragma once",
        "",
        "struct BadminTermDefinition { const char* text; unsigned char argumentCount; };",
        "inline constexpr BadminTermDefinition kBadminTerms[] = {",
        "    { nullptr, 0 },",
    ]
    for name in sorted(terms):
        message = terms[name][2]
        safe_name = name.encode("ascii", "replace").decode("ascii")
        lines.append(f"    {{ {c_bytes(message)}, {message.count('#')} }}, // {safe_name}")
    lines.extend(["};", "", f"// Generated from {len(terms)} sorted BAdmin terms.", ""])
    OUTPUT.write_text("\n".join(lines), encoding="ascii")
    print(f"Generated {OUTPUT} ({len(terms)} terms)")


if __name__ == "__main__":
    main()
