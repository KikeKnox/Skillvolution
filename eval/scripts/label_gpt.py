"""Label every query of the test and calibration sets with GPT, in batches of 10.

Resumable: labels.gpt.json is rewritten after every batch and finished qids are skipped.
Usage: python3 -I eval/scripts/label_gpt.py [--data-dir eval-data] [--workers N]
"""
import argparse
import json
import sys
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # python3 -I drops the script dir from sys.path

from oc import run_gpt  # noqa: E402

BATCH_SIZE = 10
BATCH_RETRIES = 2
MAX_QUOTA_FAILURES = 3  # consecutive; then stop instead of burning the remaining batches
QUOTA_MARKERS = ("usage_limit", "usage limit", "rate limit", "rate_limit", "quota", "429")


def load_queries(data_dir: Path) -> dict[str, str]:
    """qid -> query text only: the labeler must not see source, split or intended_negative."""
    queries = {}
    for name in ("test.v1.jsonl", "calibration.v1.jsonl"):
        for line in (data_dir / name).read_text().splitlines():
            if line.strip():
                row = json.loads(line)
                queries[row["qid"]] = row["query"]
    return queries


def catalog_text(data_dir: Path) -> tuple[str, set[str]]:
    # Built-in tier agents are always offered, so they are not part of the evaluation.
    items = [item for item in json.loads((data_dir / "items.json").read_text()) if not item["builtin"]]
    text = "\n".join(f"- {item['id']}: {item['description']}" for item in items)
    return text, {item["id"] for item in items}


def parse_labels(answer: str, qids: list[str], valid_ids: set[str]) -> dict[str, list[str]]:
    """Return {qid: ids} for every qid of the batch; raise ValueError on anything malformed."""
    start, end = answer.find("{"), answer.rfind("}")
    if start < 0 or end < start:
        raise ValueError("no JSON object")
    labels = json.loads(answer[start:end + 1])
    result = {}
    for qid in qids:
        ids = labels.get(qid)
        if not isinstance(ids, list) or not all(isinstance(i, str) for i in ids):
            raise ValueError(f"bad labels for {qid}")
        unknown = set(ids) - valid_ids
        if unknown:
            raise ValueError(f"unknown ids for {qid}: {sorted(unknown)}")
        result[qid] = sorted(set(ids))
    return result


def label_batch(batch: dict[str, str], catalog: str, valid_ids: set[str]) -> dict[str, list[str]]:
    prompt = (HERE / "prompts" / "label.md").read_text()
    prompt = prompt.replace("{{CATALOG}}", catalog)
    prompt = prompt.replace("{{QUERIES}}", "\n".join(f"- {qid}: {query}" for qid, query in batch.items()))
    last_error = None
    for _ in range(1 + BATCH_RETRIES):
        try:
            return parse_labels(run_gpt(prompt, []), list(batch), valid_ids)
        except (RuntimeError, ValueError) as error:
            last_error = error
    raise RuntimeError(last_error)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", default="eval-data")
    parser.add_argument("--workers", type=int, default=4)
    args = parser.parse_args()
    data_dir = Path(args.data_dir)
    out_path = data_dir / "labels.gpt.json"

    queries = load_queries(data_dir)
    catalog, valid_ids = catalog_text(data_dir)
    labels = json.loads(out_path.read_text()) if out_path.exists() else {}
    pending = [qid for qid in queries if qid not in labels]
    batches = [{qid: queries[qid] for qid in pending[i:i + BATCH_SIZE]} for i in range(0, len(pending), BATCH_SIZE)]
    print(f"{len(pending)} queries in {len(batches)} batches ({len(labels)} already labeled)", flush=True)

    failed = 0
    quota_failures = 0
    with ThreadPoolExecutor(max_workers=args.workers) as pool:
        futures = {pool.submit(label_batch, batch, catalog, valid_ids): batch for batch in batches}
        for future in as_completed(futures):
            batch = futures[future]
            try:
                labels.update(future.result())
            except RuntimeError as error:
                failed += 1
                print(f"FAILED batch {next(iter(batch))}..: {str(error)[:300]}", flush=True)
                quota_failures = quota_failures + 1 if any(m in str(error).lower() for m in QUOTA_MARKERS) else 0
                if quota_failures >= MAX_QUOTA_FAILURES:
                    pool.shutdown(wait=False, cancel_futures=True)
                    print(f"STOPPED: {quota_failures} consecutive quota errors; re-run after the quota resets", flush=True)
                    break
                continue
            quota_failures = 0
            out_path.write_text(json.dumps(labels, indent=1, ensure_ascii=False))
            print(f"{len(labels)}/{len(queries)} labeled", flush=True)
    print(f"done: {len(labels)}/{len(queries)} labeled, {failed} failed batches (re-run to retry)", flush=True)


if __name__ == "__main__":
    main()
