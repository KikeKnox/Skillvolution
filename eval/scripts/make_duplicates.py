"""Write two independent rewrites (English, Spanish) of every skill, to test duplicate detection.

Resumable: finished skills are appended to duplicates.v1.jsonl and skipped on re-run.
Usage: python3 -I eval/scripts/make_duplicates.py [--data-dir eval-data] [--limit N] [--workers N]
"""
import argparse
import json
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

PROMPT = Path(__file__).resolve().parent / "prompts" / "rediscover.md"
MODEL = "haiku"
BODY_CHARS = 5000
# Alternated over the skills, so half the rewrites lose something and half gain something.
CHANGES = {
    "less": "Each leaves out one step or pitfall the original has.",
    "more": "Each adds one specific, plausible step or pitfall the original lacks.",
}
TEXT = {"type": "string", "minLength": 1}
LESSON = {
    "type": "object",
    "properties": {"description": TEXT, "tags": {"type": "array", "items": TEXT}, "content": TEXT},
    "required": ["description", "tags", "content"],
}
SCHEMA = {"type": "object", "properties": {"en": LESSON, "es": LESSON}, "required": ["en", "es"]}


def run_claude(prompt: str) -> tuple[dict, float]:
    """One call without tools, settings or MCP servers, from an empty directory."""
    with tempfile.TemporaryDirectory() as cwd:
        result = subprocess.run(
            ["claude", "-p", "--model", MODEL, "--restricted", "--strict-mcp-config", "--tools", "",
             "--disable-slash-commands", "--no-session-persistence", "--output-format", "json",
             "--system-prompt", "You write technical lessons. Answer only with the requested JSON.",
             "--json-schema", json.dumps(SCHEMA)],
            input=prompt, cwd=cwd, capture_output=True, text=True, timeout=300)
    if result.returncode:
        raise RuntimeError((result.stderr or result.stdout)[:500])
    answer = json.loads(result.stdout)
    if answer.get("is_error") or not answer.get("structured_output"):
        raise RuntimeError(result.stdout[:500])
    return answer["structured_output"], answer.get("total_cost_usd", 0.0)


def rewrite(item: dict, change: str) -> tuple[dict, float]:
    prompt = (PROMPT.read_text().replace("{{CHANGE}}", CHANGES[change])
              .replace("{{DESCRIPTION}}", item["description"]).replace("{{BODY}}", item["content"][:BODY_CHARS]))
    answer, cost = run_claude(prompt)
    return {"origin": item["id"], "change": change, "en": answer["en"], "es": answer["es"]}, cost


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", default="eval-data")
    parser.add_argument("--limit", type=int)
    parser.add_argument("--workers", type=int, default=4)
    args = parser.parse_args()
    data_dir = Path(args.data_dir)
    out = data_dir / "duplicates.v1.jsonl"

    items = [i for i in json.loads((data_dir / "items.json").read_text()) if i["kind"] == "skill"]
    changes = {item["id"]: list(CHANGES)[n % 2] for n, item in enumerate(items)}
    done = {json.loads(line)["origin"] for line in out.read_text().splitlines()} if out.exists() else set()
    todo = [i for i in items if i["id"] not in done][:args.limit]
    print(f"{len(todo)} to write, {len(done)} already done", flush=True)
    total = 0.0
    with ThreadPoolExecutor(args.workers) as pool, out.open("a") as file:
        futures = {pool.submit(rewrite, item, changes[item["id"]]): item["id"] for item in todo}
        for future in as_completed(futures):
            try:
                row, cost = future.result()
            except Exception as error:  # noqa: BLE001 - reported, and retried by the next run
                print(f"{futures[future]}: {error}", flush=True)
                continue
            total += cost
            file.write(json.dumps(row, ensure_ascii=False) + "\n")
            file.flush()
    print(f"cost: ${total:.2f}")


if __name__ == "__main__":
    main()
