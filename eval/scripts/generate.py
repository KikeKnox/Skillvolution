"""Generate the frozen test set and the calibration set of search queries with GPT.

Resumable: every finished GPT call is appended to raw.jsonl and skipped on re-run.
Usage: python3 -I eval/scripts/generate.py [--data-dir eval-data] [--limit-items N]
       [--neg-batches N] [--workers N]
"""
import argparse
import json
import math
import random
import re
import sys
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # python3 -I drops the script dir from sys.path

from oc import run_gpt  # noqa: E402

PROMPTS = HERE / "prompts"
SEED = 20261208
BODY_CHARS = 1500
QUERIES_PER_ITEM = 3
NEGATIVES_PER_CALL = 10
NEGATIVE_SHARE = 0.25  # of the total, so negatives >= positives / 3
MAX_OVERLAP = 0.6
LANGS = {"es", "en", "mix"}
FORMS = {"step", "steps", "error"}
AREAS = ["web frontend", "databases and SQL", "devops and CI", "mobile apps", "data science and notebooks",
         "systems programming", "security and auth", "documentation and writing", "scripting and CLI tools",
         "APIs and integrations"]


def tokens(text: str) -> set[str]:
    return set(re.findall(r"\w+", text.lower()))


def overlap(query: str, description: str) -> float:
    query_tokens = tokens(query)
    return len(query_tokens & tokens(description)) / len(query_tokens) if query_tokens else 1.0


def parse_queries(answer: str) -> list[dict]:
    """Return the valid {query, lang, form} objects of a JSON array answer; raise ValueError if unparsable."""
    start, end = answer.find("["), answer.rfind("]")
    if start < 0 or end < start:
        raise ValueError("no JSON array")
    rows = json.loads(answer[start:end + 1])
    return [{"query": r["query"].strip(), "lang": r["lang"], "form": r["form"]}
            for r in rows
            if isinstance(r, dict) and isinstance(r.get("query"), str) and r["query"].strip()
            and r.get("lang") in LANGS and r.get("form") in FORMS]


def positive_call(item: dict) -> list[dict]:
    prompt = (PROMPTS / "generate_positive.md").read_text()
    prompt = prompt.replace("{{DESCRIPTION}}", item["description"]).replace("{{BODY}}", item["content"][:BODY_CHARS])
    return parse_queries(run_gpt(prompt, []))


def negative_call(descriptions: list[str], batch: int) -> list[dict]:
    prompt = (PROMPTS / "generate_negative.md").read_text()
    prompt = (prompt.replace("{{COUNT}}", str(NEGATIVES_PER_CALL)).replace("{{AREA}}", AREAS[batch % len(AREAS)])
              .replace("{{DESCRIPTIONS}}", "\n".join(f"- {d}" for d in descriptions)))
    return parse_queries(run_gpt(prompt, []))


def load_raw(path: Path) -> dict[str, list[dict]]:
    if not path.exists():
        return {}
    rows = (json.loads(line) for line in path.read_text().splitlines() if line.strip())
    return {row["unit"]: row["queries"] for row in rows}


def run_units(units: dict, raw_path: Path, workers: int) -> None:
    """units: unit key -> zero-arg callable. Runs the ones missing from raw.jsonl, appending as they finish."""
    done = load_raw(raw_path)
    todo = {key: call for key, call in units.items() if key not in done}
    print(f"{len(todo)} calls to run, {len(units) - len(todo)} already done", flush=True)
    with ThreadPoolExecutor(workers) as pool, raw_path.open("a") as raw:
        futures = {pool.submit(call): key for key, call in todo.items()}
        for n, future in enumerate(as_completed(futures), 1):
            key = futures[future]
            try:
                queries = future.result()
            except (RuntimeError, ValueError, KeyError) as error:  # one bad reply must not stop the batch
                print(f"FAILED {key}: {error}", file=sys.stderr, flush=True)
                continue
            raw.write(json.dumps({"unit": key, "queries": queries}) + "\n")
            raw.flush()
            print(f"[{n}/{len(todo)}] {key}: {len(queries)} queries", flush=True)


def pick_positive(item: dict, queries: list[dict], set_name: str, split: str, stats: dict) -> list[dict]:
    kept = [q for q in queries if overlap(q["query"], item["description"]) <= MAX_OVERLAP]
    stats["dropped_overlap"] += len(queries) - len(kept)
    random.Random(f"{SEED}:{set_name}:{item['id']}").shuffle(kept)
    if len(kept) < QUERIES_PER_ITEM:
        stats["short_items"] += 1
    return [{**q, "split": split, "source": item["id"], "intended_negative": False}
            for q in kept[:QUERIES_PER_ITEM]]


def build_set(set_name: str, items: list[dict], unseen: set[str], raw: dict, neg_batches: int, stats: dict) -> list[dict]:
    rows = []
    for item in items:
        queries = raw.get(f"{set_name}:{item['id']}")
        if queries:
            rows += pick_positive(item, queries, set_name, "unseen" if item["id"] in unseen else "seen", stats)
        else:
            stats["missing_items"] += 1
    wanted = math.ceil(len(rows) * NEGATIVE_SHARE / (1 - NEGATIVE_SHARE))
    seen_queries = set()
    negatives = []
    for batch in range(neg_batches):
        for q in raw.get(f"{set_name}-neg:{batch}", []):
            if q["query"].lower() not in seen_queries:
                seen_queries.add(q["query"].lower())
                negatives.append({**q, "split": None, "source": None, "intended_negative": True})
    if len(negatives) < wanted:
        stats["negatives_short_by"] += wanted - len(negatives)
    rows += negatives[:wanted]
    prefix = set_name[0]
    return [{"qid": f"{prefix}-{n:04d}", **row} for n, row in enumerate(rows, 1)]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", type=Path, default=Path("eval-data"))
    parser.add_argument("--out-dir", type=Path, help="where to write the sets (default: data-dir)")
    parser.add_argument("--limit-items", type=int, help="dry run: only the first N global non-built-in items")
    parser.add_argument("--neg-batches", type=int, help="dry run: negative calls per set (default: as many as needed)")
    parser.add_argument("--workers", type=int, default=4)
    args = parser.parse_args()
    out_dir = args.out_dir or args.data_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    items = [i for i in json.loads((args.data_dir / "items.json").read_text()) if not i["builtin"]]
    unseen = set(json.loads((args.data_dir / "split.json").read_text())["unseen"])
    if args.limit_items:
        items = items[:args.limit_items]
    descriptions = [i["description"] for i in json.loads((args.data_dir / "items.json").read_text())]

    sets = {"test": items, "calibration": [i for i in items if i["id"] not in unseen]}
    neg_batches = {}
    units = {}
    for set_name, set_items in sets.items():
        needed = math.ceil(len(set_items) * QUERIES_PER_ITEM / 3 / NEGATIVES_PER_CALL)  # positives/3 negatives
        neg_batches[set_name] = args.neg_batches or needed
        for item in set_items:
            units[f"{set_name}:{item['id']}"] = lambda item=item: positive_call(item)
        for batch in range(neg_batches[set_name]):
            # Distinct batch numbers across sets so the two negative pools do not share areas in lockstep.
            offset = batch + (0 if set_name == "test" else 5)
            units[f"{set_name}-neg:{batch}"] = lambda offset=offset: negative_call(descriptions, offset)

    raw_path = out_dir / "raw.jsonl"
    run_units(units, raw_path, args.workers)
    raw = load_raw(raw_path)

    for set_name, set_items in sets.items():
        stats = {"dropped_overlap": 0, "short_items": 0, "missing_items": 0, "negatives_short_by": 0}
        rows = build_set(set_name, set_items, unseen, raw, neg_batches[set_name], stats)
        path = out_dir / f"{set_name}.v1.jsonl"
        path.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows))
        print(f"{path}: {len(rows)} rows, {stats}")


if __name__ == "__main__":
    main()
