"""Merge the 4 Claude label parts, compare with GPT and write the gold set and the disputes file.

Usage: python3 -I eval/scripts/merge_labels.py [--data-dir eval-data]
"""
import argparse
import json
from pathlib import Path

PARTS = 4


def load_json(path: Path) -> dict:
    return json.loads(path.read_text())


def merge_claude(data_dir: Path) -> dict[str, list[str]]:
    labels = {}
    for n in range(1, PARTS + 1):
        labels.update(load_json(data_dir / f"labels.claude.part{n}.json"))
    (data_dir / "labels.claude.json").write_text(json.dumps(labels, indent=1, ensure_ascii=False))
    return labels


def strip_builtins(labels: dict, builtin_ids: set[str]) -> dict:
    return {qid: [i for i in ids if i not in builtin_ids] for qid, ids in labels.items()}


def build_gold(gpt: dict, claude: dict) -> dict[str, dict]:
    """gold = the labels when both agree exactly; otherwise null plus the ids they differ on."""
    gold = {}
    for qid in gpt:
        a, b = set(gpt[qid]), set(claude[qid])
        gold[qid] = {"gold": sorted(a) if a == b else None, "disputed": sorted(a ^ b)}
    return gold


def disputes_markdown(gold: dict, gpt: dict, claude: dict, queries: dict, descriptions: dict) -> str:
    def picks(ids: list[str]) -> str:
        return "\n".join(f"  - {i}: {descriptions[i]}" for i in ids) or "  - (none)"

    lines = ["# System 1 label disputes", "",
             "Tick the ids that really are useful for the query.", ""]
    for qid, entry in gold.items():
        if entry["gold"] is not None:
            continue
        lines += [f"## {qid}", "", f"Query: {queries[qid]}", "",
                  "GPT picked:", picks(gpt[qid]), "", "Claude picked:", picks(claude[qid]), "", "Decide:"]
        lines += [f"- [ ] {i}" for i in entry["disputed"]]
        lines.append("")
    return "\n".join(lines)


def print_counts(gold: dict, data_dir: Path) -> None:
    splits = {}
    for name in ("test", "calibration"):
        rows = (data_dir / f"{name}.v1.jsonl").read_text().splitlines()
        splits[name] = [json.loads(r)["qid"] for r in rows if r.strip()]
    for name, qids in splits.items():
        disputes = sum(gold[q]["gold"] is None for q in qids)
        print(f"{name}: {len(qids)} queries, exact agreement {100 * (len(qids) - disputes) / len(qids):.1f}%, "
              f"{disputes} disputes")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", default="eval-data")
    data_dir = Path(parser.parse_args().data_dir)

    items = load_json(data_dir / "items.json")
    # Built-in agents are out of the evaluation: drop them even if a labeler picked one.
    builtin_ids = {item["id"] for item in items if item["builtin"]}
    gpt = strip_builtins(load_json(data_dir / "labels.gpt.json"), builtin_ids)
    claude = strip_builtins(merge_claude(data_dir), builtin_ids)
    missing = set(gpt) ^ set(claude)
    if missing:
        raise SystemExit(f"GPT and Claude do not label the same qids: {len(missing)} differ, e.g. {sorted(missing)[:3]}")

    queries = {}
    for name in ("test.v1.jsonl", "calibration.v1.jsonl"):
        for line in (data_dir / name).read_text().splitlines():
            if line.strip():
                row = json.loads(line)
                queries[row["qid"]] = row["query"]
    descriptions = {item["id"]: item["description"] for item in items}

    gold = build_gold(gpt, claude)
    (data_dir / "gold.v1.json").write_text(json.dumps(gold, indent=1, ensure_ascii=False))
    (data_dir / "disputes.md").write_text(disputes_markdown(gold, gpt, claude, queries, descriptions))
    print_counts(gold, data_dir)


if __name__ == "__main__":
    main()
