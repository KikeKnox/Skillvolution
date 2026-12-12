"""Does the per-prompt hook help Claude Code find and use the right vault skill? A/B/C on the same tasks.

Variants (all keep the SessionStart hook and the managed skills, as a real install does; no Stop hook):
  A current   SessionStart + UserPromptSubmit running `skillvolution hook prompt` (System 1 suggestions)
  B reminder  SessionStart + UserPromptSubmit that only echoes a fixed reminder (never reads the prompt)
  C none      SessionStart only

Everything Skillvolution-side runs in a throwaway HOME (binary, daemon, MCP server, hooks). Claude Code keeps the real HOME
for auth but loads no user settings/hooks/skills/MCP: --setting-sources project, --strict-mcp-config, and the project's
.claude/ in each case's empty working dir holds only our hooks and the managed skills. One System 1 daemon stays warm.

Usage: python3 -I eval/scripts/hook_variants.py setup  --work DIR [--skip-build]
       python3 -I eval/scripts/hook_variants.py run    --work DIR [--n 48] [--variants A,B,C] [--budget 15] [--parallel 4] [--only qid ...]
       python3 -I eval/scripts/hook_variants.py report --work DIR
Resumable (finished cases in DIR/runs are skipped). Output: eval-data/hook_variants.{json,report.md}."""
import argparse, json, math, os, queue, re, shutil, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "eval-data"
MODEL = "ibm-granite/granite-embedding-97m-multilingual-r2@d0638e6c9b1f30388df3fd3187951b547c422883"
EVIDENCE = ("Applied this lesson on a real task: the failure reproduced before the change, the procedure fixed it, "
            "and the verification step passed afterwards. Checked on two further runs.")
STUB = "\n\n## When to use\nSee above.\n\n## Procedure\nSee above.\n\n## Pitfalls\nSee above.\n\n## Verification\nSee above."
REMINDER = ("Skillvolution: if this task is not trivial, first call search_skills (query in English, as the tool asks) "
            "and get_skill any clear match.")
VARIANTS = {"A": "current", "B": "reminder", "C": "none"}
MCP_TOOLS = ["search_skills", "get_skill", "search_agents", "compare_candidate"]  # read-only: runs must not change the vault
ALL_TOOLS = ["get_skill", "install_agent", "list_models", "publish_agent", "publish_skill", "report_skill_outcome",
             "search_agents", "search_skills", "usage_report", "compare_candidate"]


def paths(work):
    w = Path(work).resolve()
    return dict(w=w, h=w / "h", db=w / "h/.skillvolution/skills.db", runs=w / "runs", cases=w / "cases",
                sv=str(ROOT / "target/release/skillvolution"), daemon=str(ROOT / "target/release/skillvolution-system1"))


def henv(P):
    h = P["h"]
    e = {k: v for k, v in os.environ.items() if k not in ("SKILLVOLUTION_DB", "CLAUDE_PROJECT_DIR")}
    e.update(HOME=str(h), XDG_CONFIG_HOME=str(h / "c"), XDG_DATA_HOME=str(h / "d"), XDG_CACHE_HOME=str(h / "k"),
             XDG_STATE_HOME=str(h / "s"), XDG_RUNTIME_DIR=str(h / "x"))
    return e


SKEYS = ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR")


def cli(P, *a, stdin=None, cwd=None):
    return subprocess.run([P["sv"], "--db", str(P["db"]), *a], input=stdin, capture_output=True, text=True,
                          env=henv(P), cwd=cwd or P["w"], timeout=300)


class Mcp:
    def __init__(self, P):
        self.p = subprocess.Popen([P["sv"], "--db", str(P["db"]), "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, env=henv(P), cwd=P["w"])
        self.q, self.n = queue.Queue(), 0
        threading.Thread(target=lambda: [self.q.put(l) for l in self.p.stdout], daemon=True).start()
        self.rpc("initialize", {"protocolVersion": "2025-06-18"})

    def rpc(self, m, params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": m, "params": params}) + "\n")
        self.p.stdin.flush()
        return json.loads(self.q.get(timeout=180))

    def call(self, tool, args):
        r = self.rpc("tools/call", {"name": tool, "arguments": args}).get("result") or {"isError": True, "content": [{"text": "rpc error"}]}
        t = r["content"][0]["text"]
        return (True, t) if r.get("isError") else (False, json.loads(t))

    def close(self):
        self.p.kill(); self.p.wait()


def setup(a):
    P = paths(a.work)
    if not a.skip_build:
        subprocess.run(["cargo", "build", "--release", "--locked", "--bin", "skillvolution"], cwd=ROOT, check=True)
        subprocess.run(["cargo", "build", "--release", "--locked", "-p", "skillvolution-system1"], cwd=ROOT, check=True)
    h = P["h"]
    for d in (h, h / "c", h / "d", h / "k", h / "s", h / "x", P["runs"], P["cases"]):
        d.mkdir(parents=True, exist_ok=True)
    os.chmod(h / "x", 0o700)
    mdir = h / ".skillvolution/system1/models" / MODEL
    if not mdir.exists():
        mdir.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(DATA / "models/granite", mdir)
    r = cli(P, "system1", "install", "--from", P["daemon"])
    print("install", r.returncode, (r.stdout + r.stderr)[-300:])
    mcp = Mcp(P)  # the daemon starts with the first MCP server and stays warm
    items = [i for i in json.load(open(DATA / "items.json")) if i["kind"] == "skill"]
    bad = []
    for it in items:
        args = {"id": it["id"], "description": it["description"], "tags": it["tags"], "content": it["content"], "evidence": EVIDENCE,
                "expected_version": 0, "scope": "global", "verdict": "keep global",
                "verdict_reason": "Distinct from the vault: no existing skill covers this cause and fix."}
        for _ in range(4):
            err, out = mcp.call("publish_skill", args)
            if not err:
                break
            if "resembles the existing skill" in out and "compared_with" not in args:
                e2, cmp = mcp.call("compare_candidate", {k: args[k] for k in ("id", "description", "tags", "content")})
                args["compared_with"] = [m["id"] for m in cmp["matches"]]
            elif "##" in out or "heading" in out:
                args["content"] += STUB
            elif "Use when" in out:
                args["description"] = ("Use when " + args["description"][0].lower() + args["description"][1:])[:280]
            else:
                break
        if err:
            bad.append((it["id"], out[:200]))
    print("published", len(items) - len(bad), "of", len(items), bad)
    err, out = mcp.call("search_skills", {"query": "flaky test fails only in CI because of timing", "limit": 3})
    print("warm-up search engine:", None if err else out.get("engine"))
    mcp.close()
    print(cli(P, "system1", "status").stdout)
    # a free baseline: the daemon must stay up after the MCP server exits
    time.sleep(2)
    print("daemon alive:", bool(daemon_pids(P)))


def daemon_pids(P):
    out = []
    for p in Path("/proc").glob("[0-9]*"):
        try:
            if os.readlink(p / "exe").startswith(str(P["h"])):
                out.append(int(p.name))
        except OSError:
            pass
    return out


def tasks(n):
    gold = json.load(open(DATA / "gold.v1.json"))
    test = [json.loads(l) for l in open(DATA / "test.v1.jsonl")]
    out = []
    for lang in ("es", "en"):
        pos = [q for q in test if q["lang"] == lang and gold[q["qid"]]["gold"]]
        neg = [q for q in test if q["lang"] == lang and gold[q["qid"]]["gold"] == []]
        npos, nneg = round(n / 2 * 2 / 3), round(n / 2 / 3)
        # spread the picks over the file, and over distinct sources for the positives
        def spread(pool, k, dedupe=True):
            pool = sorted(pool, key=lambda q: q["qid"])
            step = max(1, len(pool) // k)
            pick, srcs = [], set()
            for q in pool[::step] + pool:
                if len(pick) == k:
                    break
                if q in pick or dedupe and q["source"] in srcs and len(pool) > 3 * k:
                    continue
                pick.append(q); srcs.add(q["source"])
            return pick
        for q in spread(pos, npos) + spread(neg, nneg, dedupe=False):
            out.append({"qid": q["qid"], "lang": lang, "query": q["query"], "gold": gold[q["qid"]]["gold"]})
    # interleave: positives and negatives, es and en alternate, so a budget stop leaves a balanced set
    es = [t for t in out if t["lang"] == "es"]; en = [t for t in out if t["lang"] == "en"]
    mixed = []
    for i in range(max(len(es), len(en))):
        mixed += [x[i] for x in (es, en) if i < len(x)]
    return mixed


def case_dir(P, variant, qid):
    d = P["cases"] / variant / qid
    ck = d / ".claude"
    (ck / "skills").mkdir(parents=True, exist_ok=True)
    names = re.findall(r'\(\s*"([a-z-]+)",\s*include_str!', (ROOT / "src/setup/mod.rs").read_text())
    for name in names:
        (ck / "skills" / name).mkdir(exist_ok=True)
        shutil.copy(ROOT / "assets" / name / "SKILL.md", ck / "skills" / name / "SKILL.md")
    env = " ".join(f"{k}={shlex(os.fspath(v))}" for k, v in henv(P).items() if k in SKEYS)
    base = f"env {env} {shlex(P['sv'])} --db {shlex(str(P['db']))} hook"
    hooks = {"SessionStart": [{"hooks": [{"type": "command", "command": f"{base} session-start"}]}]}
    if variant == "A":
        hooks["UserPromptSubmit"] = [{"hooks": [{"type": "command", "command": f"{base} prompt"}]}]
    elif variant == "B":
        out = json.dumps({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": REMINDER}})
        hooks["UserPromptSubmit"] = [{"hooks": [{"type": "command", "command": f"cat >/dev/null; echo {shlex(out)}"}]}]
    (ck / "settings.json").write_text(json.dumps({"hooks": hooks}, indent=1))
    return d


def shlex(s):
    return "'" + s.replace("'", "'\\''") + "'"


def run_one(P, variant, t, spend, budget):
    out = P["runs"] / f"{variant}.{t['qid']}.jsonl"
    if out.exists() and '"type":"result"' in out.read_text():
        return
    if spend["total"] > budget:
        return
    d = case_dir(P, variant, t["qid"])
    cfg = {"mcpServers": {"skillvolution": {"type": "stdio", "command": P["sv"], "args": ["--db", str(P["db"]), "serve"],
                                             "env": {k: v for k, v in henv(P).items() if k in SKEYS}}}}
    allowed = ["mcp__skillvolution__" + x for x in MCP_TOOLS] + ["Read", "Glob", "Grep", "Skill"]
    denied = ["mcp__skillvolution__" + x for x in ALL_TOOLS if x not in MCP_TOOLS]
    cmd = ["claude", "-p", "--model", "sonnet", "--output-format", "stream-json", "--verbose", "--include-hook-events",
           "--max-turns", "6", "--setting-sources", "project", "--strict-mcp-config", "--mcp-config", json.dumps(cfg),
           "--tools", "Read,Glob,Grep,Skill", "--allowedTools", ",".join(allowed), "--disallowedTools", ",".join(denied),
           "--permission-mode", "dontAsk", "--no-session-persistence"]
    env = {k: v for k, v in os.environ.items() if k not in ("SKILLVOLUTION_DB", "CLAUDE_PROJECT_DIR")}  # real HOME: auth
    t0 = time.time()
    r = subprocess.run(cmd, input=t["query"], capture_output=True, text=True, cwd=d, env=env, timeout=900)
    out.write_text(r.stdout)
    (P["runs"] / f"{variant}.{t['qid']}.wall").write_text(str(time.time() - t0))
    if r.stderr.strip():
        (P["runs"] / f"{variant}.{t['qid']}.stderr").write_text(r.stderr[-2000:])
    for l in reversed(r.stdout.splitlines()):
        if l.startswith("{") and '"type":"result"' in l.replace('"type": "result"', '"type":"result"'):
            spend["total"] += json.loads(l).get("total_cost_usd") or 0
            break


def run(a):
    P = paths(a.work)
    if not daemon_pids(P):
        mcp = Mcp(P); mcp.call("search_skills", {"query": "warm up the embedding daemon", "limit": 3}); mcp.close()
        time.sleep(1)
    ts = tasks(a.n)
    if a.only:
        ts = [t for t in ts if t["qid"] in a.only]
    json.dump(ts, open(P["w"] / "tasks.json", "w"), indent=1, ensure_ascii=False)
    spend = {"total": sum(json.loads(l).get("total_cost_usd") or 0 for f in P["runs"].glob("*.jsonl")
                          for l in f.read_text().splitlines()[-1:] if l.startswith("{"))}
    jobs = [(v, t) for t in ts for v in a.variants.split(",")]  # same task, all variants, then the next task
    with ThreadPoolExecutor(a.parallel) as ex:
        list(ex.map(lambda j: run_one(P, j[0], j[1], spend, a.budget), jobs))
    print("spend so far: $%.2f" % spend["total"], "| daemon alive:", bool(daemon_pids(P)))


# ---------------------------------------------------------------- report
ES = set("el la los las de que para con una un en por cuando como se es del al y lo su mi me tengo quiero necesito hacer fallo error".split())


def is_spanish(q):
    w = re.findall(r"[a-záéíóúñü]+", q.lower())
    return bool(re.search(r"[áéíóúñ¿¡]", q.lower())) or sum(x in ES - {"se", "es", "error", "no", "me", "su", "mi", "y", "lo", "un", "con", "en"} for x in w) >= 2


def wilson(k, n, z=1.96):
    if n == 0:
        return (0, 0)
    p = k / n
    c = (p + z * z / (2 * n)) / (1 + z * z / n)
    s = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / (1 + z * z / n)
    return (max(0, c - s), min(1, c + s))


def parse(path, gold_ids):
    ev = [json.loads(l) for l in path.read_text().splitlines() if l.startswith("{")]
    res = ev[-1] if ev and ev[-1].get("type") == "result" else {}
    names, searches, gets, found_search, ctx, engines = {}, [], [], set(), "", set()
    init = next((e for e in ev if e.get("type") == "system" and e.get("subtype") == "init"), {})
    for e in ev:
        if e.get("type") == "assistant":
            for b in e["message"]["content"]:
                if b.get("type") == "tool_use":
                    names[b["id"]] = b
                    if b["name"].endswith("search_skills"):
                        searches.append(b["input"].get("query", ""))
                    if b["name"].endswith("get_skill"):
                        gets.append(b["input"].get("id"))
        if e.get("type") == "user":
            c = e["message"].get("content")
            for b in c if isinstance(c, list) else []:
                if isinstance(b, dict) and b.get("type") == "tool_result" and names.get(b["tool_use_id"], {}).get("name", "").endswith("search_skills"):
                    txt = b["content"] if isinstance(b["content"], str) else "".join(x.get("text", "") for x in b["content"])
                    try:
                        j = json.loads(txt)
                        found_search |= {s["id"] for s in j.get("skills", [])}
                        engines.add(j.get("engine"))
                    except Exception:
                        pass
        if e.get("type") == "system" and e.get("subtype") in ("hook_response", "hook_started") and "UserPromptSubmit" in json.dumps(e.get("hook_event", e)):
            if e.get("subtype") == "hook_response":
                ctx += e.get("stdout", "") or e.get("output", "")
    inj = set(re.findall(r"^- ([a-z0-9-]+)", json.loads(ctx)["hookSpecificOutput"]["additionalContext"], re.M)) if ctx.strip().startswith("{") else set()
    u = res.get("usage", {})
    return dict(searches=searches, gets=gets, found_search=sorted(found_search), injected=sorted(inj), engines=sorted(map(str, engines)),
                cost=res.get("total_cost_usd"), turns=res.get("num_turns"), error=res.get("is_error", True) if res else True,
                tokens_in=(u.get("input_tokens", 0) + u.get("cache_creation_input_tokens", 0) + u.get("cache_read_input_tokens", 0)),
                tokens_out=u.get("output_tokens", 0), subtype=res.get("subtype"), tools_init=init.get("tools"), skills_init=init.get("skills"),
                mcp_init=init.get("mcp_servers"), final=(res.get("result") or "")[:300])


def report(a):
    P = paths(a.work)
    ts = json.load(open(P["w"] / "tasks.json"))
    rows = []
    for v in VARIANTS:
        for t in ts:
            f = P["runs"] / f"{v}.{t['qid']}.jsonl"
            if not f.exists():
                continue
            r = parse(f, t["gold"])
            g = set(t["gold"])
            r.update(variant=v, qid=t["qid"], lang=t["lang"], kind="pos" if g else "neg", query=t["query"], gold=t["gold"])
            r["searched"] = bool(r["searches"])
            r["found"] = bool(g & (set(r["found_search"]) | set(r["injected"])))
            r["used"] = bool(g & set(r["gets"]))
            r["wrong_load"] = bool(set(r["gets"]) - g)
            r["en_queries"] = [not is_spanish(q) for q in r["searches"]]
            rows.append(r)
    # keep only tasks completed by every variant present, so the comparison is on the same tasks
    done = {v: {r["qid"] for r in rows if r["variant"] == v and not r["error"]} for v in VARIANTS}
    common = set.intersection(*[s for s in done.values() if s]) if any(done.values()) else set()
    rows = [r for r in rows if r["qid"] in common]
    json.dump(rows, open(DATA / "hook_variants.json", "w"), indent=1, ensure_ascii=False)
    L = ["# Per-prompt hook: current vs fixed reminder vs none\n",
         f"Model sonnet via `claude -p`, max 6 turns, one run per cell. Tasks completed by all variants: {len(common)}. "
         "Small sample: read differences of a few tasks as noise.\n"]

    def frac(rs, key):
        k = sum(bool(r[key]) for r in rs)
        return f"{k}/{len(rs)}"

    def table(title, flt):
        L.append(f"\n## {title}\n")
        L.append("| variant | n | searched | found (pos) | used (pos) | used 95% CI | wrong load | EN queries | cost/task | tokens in/out per task |")
        L.append("|---|---|---|---|---|---|---|---|---|---|")
        for v, name in VARIANTS.items():
            rs = [r for r in rows if r["variant"] == v and flt(r)]
            if not rs:
                continue
            pos = [r for r in rs if r["kind"] == "pos"]
            k = sum(r["used"] for r in pos)
            lo, hi = wilson(k, len(pos))
            qs = [x for r in rs for x in r["en_queries"]]
            L.append(f"| {v} {name} | {len(rs)} | {frac(rs, 'searched')} | {frac(pos, 'found')} | {k}/{len(pos)} | {lo:.0%}-{hi:.0%} | "
                     f"{frac(rs, 'wrong_load')} | {sum(qs)}/{len(qs)} | ${sum(r['cost'] or 0 for r in rs) / len(rs):.3f} | "
                     f"{sum(r['tokens_in'] for r in rs) // len(rs)}/{sum(r['tokens_out'] for r in rs) // len(rs)} |")
    table("All tasks", lambda r: True)
    table("Spanish prompts", lambda r: r["lang"] == "es")
    table("English prompts", lambda r: r["lang"] == "en")
    table("Positives only", lambda r: r["kind"] == "pos")
    table("Negatives only (wrong load = loaded any skill)", lambda r: r["kind"] == "neg")
    L.append("\n## Spanish prompts: the search query the agent wrote\n")
    n = 0
    for r in rows:
        if r["variant"] == "C" and r["lang"] == "es" and r["searches"] and n < 6:
            L.append(f"- prompt: {r['query'][:110]!r} -> query: {r['searches'][0][:110]!r}"); n += 1
    L.append("\n## Paired (positives): tasks where variants differ in `used`\n")
    pos_q = sorted(q for q in common if any(r["qid"] == q and r["kind"] == "pos" for r in rows))
    u = {(r["variant"], r["qid"]): r["used"] for r in rows}
    for x, y in (("A", "B"), ("A", "C"), ("B", "C")):
        L.append(f"- {x} only {sum(u[x, q] and not u[y, q] for q in pos_q)}, {y} only {sum(u[y, q] and not u[x, q] for q in pos_q)}, both {sum(u[x, q] and u[y, q] for q in pos_q)}, neither {sum(not u[x, q] and not u[y, q] for q in pos_q)}")
    ra = [r for r in rows if r["variant"] == "A"]
    L.append(f"\nVariant A: hook injected suggestions on {sum(bool(r['injected']) for r in ra)}/{len(ra)} tasks "
             f"(positives {sum(bool(r['injected']) for r in ra if r['kind'] == 'pos')}/{sum(r['kind'] == 'pos' for r in ra)}, "
             f"negatives {sum(bool(r['injected']) for r in ra if r['kind'] == 'neg')}/{sum(r['kind'] == 'neg' for r in ra)}); "
             f"gold among the injected ids on {sum(bool(set(r['gold']) & set(r['injected'])) for r in ra if r['kind'] == 'pos')} positives; "
             f"positives with a wrong-only injection: {sum(bool(r['injected']) and not set(r['gold']) & set(r['injected']) for r in ra if r['kind'] == 'pos')}, "
             f"of which the agent then did not search: {sum(bool(r['injected']) and not set(r['gold']) & set(r['injected']) and not r['searched'] for r in ra if r['kind'] == 'pos')}.")
    L.append(f"\n## Cost\n\nTotal spend in the reported runs: ${sum(r['cost'] or 0 for r in rows):.2f}")
    L.append("\n## Per-task detail (used = got a gold skill)\n")
    L.append("| qid | lang | kind | A used/searched | B used/searched | C used/searched |\n|---|---|---|---|---|---|")
    for q in sorted(common):
        cells = []
        for v in VARIANTS:
            r = next((x for x in rows if x["variant"] == v and x["qid"] == q), None)
            cells.append("-" if not r else f"{int(r['used'])}/{int(r['searched'])}")
        r0 = next(x for x in rows if x["qid"] == q)
        L.append(f"| {q} | {r0['lang']} | {r0['kind']} | " + " | ".join(cells) + " |")
    (DATA / "hook_variants.report.md").write_text("\n".join(L) + "\n")
    print("\n".join(L[:40]))


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["setup", "run", "report"])
    ap.add_argument("--work", required=True)
    ap.add_argument("--skip-build", action="store_true")
    ap.add_argument("--n", type=int, default=48)
    ap.add_argument("--variants", default="A,B,C")
    ap.add_argument("--budget", type=float, default=15.0)
    ap.add_argument("--parallel", type=int, default=4)
    ap.add_argument("--only", nargs="*", default=[])
    A = ap.parse_args()
    {"setup": setup, "run": run, "report": report}[A.cmd](A)
