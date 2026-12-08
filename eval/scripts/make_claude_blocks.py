"""Prepare the Claude labelers' inputs: the catalog and 4 disjoint blocks of {qid, query}.

Usage: python3 -I eval/scripts/make_claude_blocks.py [--data-dir eval-data]
"""
import argparse
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # python3 -I drops the script dir from sys.path

from label_gpt import catalog_text, load_queries  # noqa: E402

BLOCKS = 4


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", default="eval-data")
    data_dir = Path(parser.parse_args().data_dir)
    out_dir = data_dir / "claude"
    out_dir.mkdir(exist_ok=True)

    catalog, _ = catalog_text(data_dir)
    (out_dir / "catalog.md").write_text(catalog + "\n")

    queries = list(load_queries(data_dir).items())
    for n in range(BLOCKS):
        rows = [{"qid": qid, "query": query} for qid, query in queries[n::BLOCKS]]
        (out_dir / f"block{n + 1}.jsonl").write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows))
        print(f"block{n + 1}: {len(rows)} queries")


if __name__ == "__main__":
    main()
