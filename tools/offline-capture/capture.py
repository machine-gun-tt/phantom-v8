"""Offline cassette & archetype capture helper (dev-only tool; excluded from wheel/runtime)."""
import argparse
import json
from pathlib import Path
from typing import Any


def build_cassette(url: str, html: str, responses: list[dict[str, Any]]) -> dict[str, Any]:
    return {
        "schema_version": 1,
        "recorded_epoch_ms": 1735344000000,
        "entry_url": url,
        "entries": [
            {"method": "GET", "url": url, "status": 200, "headers": {"content-type": "text/html"}, "body": html},
            *responses,
        ],
    }


def main() -> None:
    parser = argparse.ArgumentParser(description="Capture offline fixture cassette JSON")
    parser.add_argument("--url", required=True)
    parser.add_argument("--html-file", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()

    html = args.html_file.read_text(encoding="utf-8")
    cassette = build_cassette(args.url, html, [])
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(cassette, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"Wrote cassette to {args.out}")


if __name__ == "__main__":
    main()
