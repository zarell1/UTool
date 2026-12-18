#!/usr/bin/env python3
"""
Подпись манифеста обновления UTool ключом Ed25519.

Канонический JSON (то, что подписывается) строится по тем же правилам, что и в
UpdateService.cs (C#): поля объекта в алфавитном порядке, без пробелов, без поля
"signature". Это гарантирует, что подпись, сделанная этим скриптом, проверится в клиенте.

Использование:
  python scripts/sign-manifest.py \
    --manifest release/manifest.json \
    --private-key-base64 "BASE64_32BYTE_PRIVATE_KEY"

Приватный ключ передаётся как base64-строка raw 32 байт (для CI — из секрета
SIGNING_PRIVATE_KEY). Публичный ключ зашит в UpdateService.cs.
"""
import argparse
import base64
import json
import os
import sys

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.exceptions import InvalidKey


def canonical_part(obj, skip_field="signature") -> object:
    """Возвращает копию объекта с удалённым полем skip_field. dict→с сортировкой ключей."""
    if isinstance(obj, dict):
        return {k: canonical_part(v, skip_field)
                for k, v in sorted(obj.items()) if k != skip_field}
    if isinstance(obj, list):
        return [canonical_part(v, skip_field) for v in obj]
    return obj


def canonical_bytes(obj) -> bytes:
    """Канонический JSON: sort_keys=True, без пробелов. Совпадает с C# Utf8JsonWriter."""
    return json.dumps(canonical_part(obj), sort_keys=False,
                      separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def load_private_key(b64: str) -> Ed25519PrivateKey:
    raw = base64.b64decode(b64)
    if len(raw) != 32:
        raise ValueError(f"Ожидался raw Ed25519 ключ 32 байта, получено {len(raw)}.")
    return Ed25519PrivateKey.from_private_bytes(raw)


def main() -> int:
    p = argparse.ArgumentParser(description="Подпись манифеста обновления UTool (Ed25519).")
    p.add_argument("--manifest", required=True, help="Путь к manifest.json (без подписи).")
    p.add_argument("--private-key-base64",
                   help="Приватный ключ Ed25519, raw 32 байта, base64. По умолчанию SIGNING_PRIVATE_KEY.")
    args = p.parse_args()
    private_key_base64 = args.private_key_base64 or os.environ.get("SIGNING_PRIVATE_KEY")
    if not private_key_base64:
        p.error("--private-key-base64 or SIGNING_PRIVATE_KEY is required")

    with open(args.manifest, "r", encoding="utf-8") as f:
        manifest = json.load(f)

    # Проверяем, что подписываем именно каноничную форму без signature.
    if "signature" in manifest:
        print("WARNING: existing manifest signature will be replaced.", file=sys.stderr)

    try:
        key = load_private_key(private_key_base64)
    except (ValueError, InvalidKey) as e:
        print(f"ERROR: неверный приватный ключ: {e}", file=sys.stderr)
        return 2

    payload = canonical_bytes(manifest)
    signature = key.sign(payload)
    manifest["signature"] = base64.b64encode(signature).decode("ascii")

    with open(args.manifest, "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2, ensure_ascii=False)
        f.write("\n")

    print(f"OK: signature added to {args.manifest}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
