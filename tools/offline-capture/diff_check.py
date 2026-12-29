"""Compare two target.manifest.json or WebIDL schema snapshots for drift detection."""
import argparse
import json
from pathlib import Path


def diff_manifests(baseline_path: Path, current_path: Path) -> int:
    base = json.loads(baseline_path.read_text(encoding="utf-8"))
    curr = json.loads(current_path.read_text(encoding="utf-8"))

    base_ids = set(base.get("touched_api_ids", []))
    curr_ids = set(curr.get("touched_api_ids", []))
    added = sorted(curr_ids - base_ids)
    removed = sorted(base_ids - curr_ids)
    missing = sorted(set(curr.get("missing_apis", [])) - set(base.get("missing_apis", [])))

    print(f"Added API IDs   : {added}")
    print(f"Removed API IDs : {removed}")
    print(f"New Missing APIs: {missing}")
    return 1 if (added or missing) else 0


def main() -> None:
    parser = argparse.ArgumentParser(description="Diff two phantom-v8 target manifests")
    parser.add_argument("baseline", type=Path)
    parser.add_argument("current", type=Path)
    args = parser.parse_args()
    raise SystemExit(diff_manifests(args.baseline, args.current))


if __name__ == "__main__":
    main()
