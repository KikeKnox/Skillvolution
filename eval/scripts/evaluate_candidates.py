"""Run the evaluator (a fresh claude -p subagent) once on each candidate lesson of a set and score it.
Usage: python3 -I eval/scripts/evaluate_candidates.py setup|check|run|score --work DIR --set v1|v2
           [--rules working|<git rev>[=name]] [--labels new,improves,...] [--only CASE ...]
DIR holds bin/skillvolution, bin/skillvolution-system1 and the vaults (setup builds them from eval-data/items.json).
Rules (assets/skill-evaluation/SKILL.md and the section 5 prompt of assets/evolution/SKILL.md) come from the
working tree or from `git show <rev>:...`, and are frozen into DIR/rules/<name>/ on first use.
Resumable: finished cases (DIR/runs/<set>.<name>/<case>.jsonl with a result line) are skipped.
Outputs: eval-data/evaluator.<set>.<name>.{json,report.md}."""
import argparse, json, os, re, shutil, subprocess, sys, time, queue, threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "eval-data"
ap = argparse.ArgumentParser()
ap.add_argument("cmd", choices=["setup", "check", "run", "score"])
ap.add_argument("--work", required=True)
ap.add_argument("--set", dest="set", default="v1", choices=["v1", "v2"])
ap.add_argument("--rules", default="working")
ap.add_argument("--labels", default="")
ap.add_argument("--only", nargs="*", default=[])
A = ap.parse_args()
SRC, _, NAME = A.rules.partition("=")
NAME = re.sub(r"[^A-Za-z0-9.-]", "-", NAME or SRC)
EV = Path(A.work).resolve()
SV, DAEMON = str(EV / "bin/skillvolution"), str(EV / "bin/skillvolution-system1")
H, V, WORK = EV / "h", EV / "v", EV / "w"
VD = V if A.set == "v1" else V / A.set  # v1 vaults keep their original place
RUNS = EV / "runs" / f"{A.set}.{NAME}" if (A.set, NAME) != ("v1", "legacy") else EV / "runs"
OUT = DATA / f"evaluator.{A.set}.{NAME}"
MODEL = "ibm-granite/granite-embedding-97m-multilingual-r2@d0638e6c9b1f30388df3fd3187951b547c422883"
EVIDENCE = ("Applied this lesson on a real task: the failure reproduced before the change, the procedure fixed it, "
            "and the verification step passed afterwards. Checked on two further runs.")
STUB = "\n\n## When to use\nSee above.\n\n## Procedure\nSee above.\n\n## Pitfalls\nSee above.\n\n## Verification\nSee above."
HEADS = ["## When to use", "## Procedure", "## Pitfalls", "## Verification"]


def henv():
    e = {k: v for k, v in os.environ.items() if k not in ("SKILLVOLUTION_DB", "CLAUDE_PROJECT_DIR")}
    e.update(HOME=str(H), XDG_CONFIG_HOME=str(H / "c"), XDG_DATA_HOME=str(H / "d"), XDG_CACHE_HOME=str(H / "k"),
             XDG_STATE_HOME=str(H / "s"), XDG_RUNTIME_DIR=str(H / "x"))
    return e


def cli(*a, db=None, stdin=None):
    cmd = [SV] + (["--db", str(db)] if db else []) + list(a)
    return subprocess.run(cmd, input=stdin, capture_output=True, text=True, env=henv(), cwd=WORK, timeout=300)


class Mcp:
    def __init__(self, db):
        self.p = subprocess.Popen([SV, "--db", str(db), "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, env=henv(), cwd=WORK)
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


def key():
    k = {k["case"]: k for k in json.load(open(DATA / f"candidates.key.{A.set}.json"))}
    lab = [x for x in A.labels.split(",") if x]
    return {c: r for c, r in k.items() if not lab or r["label"] in lab}


def cands():
    return json.load(open(DATA / f"candidates.{A.set}.json"))


def rules(name):
    """Frozen copy of a rules file ('evolution' or 'skill-evaluation')."""
    f = EV / "rules" / NAME / f"{name}.md"
    if not f.exists():
        f.parent.mkdir(parents=True, exist_ok=True)
        path = f"assets/{name}/SKILL.md"
        f.write_text((ROOT / path).read_text() if SRC == "working" else
                     subprocess.run(["git", "show", f"{SRC}:{path}"], cwd=ROOT, capture_output=True, text=True, check=True).stdout)
    return f.read_text()


def setup():
    for d in (H, V, VD, RUNS, WORK):
        d.mkdir(parents=True, exist_ok=True)
    for d in "cdksx":
        (H / d).mkdir(exist_ok=True)
    os.chmod(H / "x", 0o700)
    full = V / "full.db"
    if not full.exists():
        mdir = H / ".skillvolution/system1/models" / MODEL
        if not mdir.exists():
            mdir.parent.mkdir(parents=True)
            shutil.copytree(DATA / "models/granite", mdir)
        r = cli("system1", "install", "--from", DAEMON, db=full)
        print("install", r.returncode, (r.stdout + r.stderr)[-300:])
        tmp = V / "full.tmp.db"
        for f in V.glob("full.tmp.db*"): f.unlink()
        mcp = Mcp(tmp)
        items = [i for i in json.load(open(DATA / "items.json")) if i["kind"] == "skill"]
        bad = []
        for it in items:
            a = {"id": it["id"], "description": it["description"], "tags": it["tags"], "content": it["content"],
                 "evidence": EVIDENCE, "expected_version": 0, "scope": "global", "verdict": "keep global",
                 "verdict_reason": "Distinct from the vault: no existing skill covers this cause and fix."}
            for _ in range(4):
                err, out = mcp.call("publish_skill", a)
                if not err: break
                if "resembles the existing skill" in out and "compared_with" not in a:
                    e2, cmp = mcp.call("compare_candidate", {k: a[k] for k in ("id", "description", "tags", "content")})
                    a["compared_with"] = [m["id"] for m in cmp["matches"]]
                elif "##" in out or "heading" in out:
                    a["content"] += STUB
                elif "Use when" in out:
                    a["description"] = ("Use when " + a["description"][0].lower() + a["description"][1:])[:280]
                else:
                    break
            if err: bad.append((it["id"], out[:200]))
        mcp.close()
        print("published", len(items) - len(bad), "of", len(items), bad)
        r = cli("backup", str(full), db=tmp); print("backup", r.returncode, r.stderr[-200:])
        if r.returncode: sys.exit(1)
        for f in V.glob("full.tmp.db*"): f.unlink()
    k = key()
    for c, row in k.items():
        p = VD / f"{c}.db"
        if p.exists(): continue
        t = VD / f"{c}.tmp"
        shutil.copy(full, t)
        if row["label"] == "new":
            r = cli("purge", row["origin"], "--force", db=t)
            if r.returncode: print("purge fail", c, r.stderr); sys.exit(1)
        os.rename(t, p)
    print("vaults:", len(list(VD.glob("case-*.db"))), "rules frozen:", len(rules("evolution")), len(rules("skill-evaluation")))


def pcall(db, c):
    return Mcp(db), {"id": c["id"], "description": c["description"], "tags": c["tags"], "content": c["content"]}


def check():
    """compare_candidate on every vault: engine, origin listed / absent."""
    k, cs, out = key(), cands(), {}
    for c, row in k.items():
        m = Mcp(VD / f"{c}.db")
        err, r = m.call("compare_candidate", {x: cs[c][x] for x in ("id", "description", "tags", "content")})
        m.close()
        ids = [] if err else [x["id"] for x in r["matches"]]
        sim = None if err else next((x.get("similarity") for x in r["matches"] if x["id"] == row["origin"]), None)
        out[c] = {"err": r if err else None, "engine": None if err else r["engine"], "ids": ids, "origin_listed": row["origin"] in ids, "sim": sim}
    json.dump(out, open(VD / "check.json", "w"), indent=1)
    bad = [c for c, o in out.items() if o["engine"] != "system1"]
    print("not system1:", bad)
    for lab in ("new", "improves", "duplicate", "not-worth"):
        cc = [c for c in k if k[c]["label"] == lab]
        if not cc: continue
        print(lab, "origin listed:", sum(out[c]["origin_listed"] for c in cc), "/", len(cc), "mean matches", sum(len(out[c]["ids"]) for c in cc) / len(cc))


def prompt(c):
    t = rules("evolution")
    sec = t.split("## 5. Evaluate")[1]
    tmpl = re.search(r"```text\n(.*?)```", sec, re.S).group(1)
    head, _ = tmpl.split("Candidate:\n")
    return head + ("Candidate:\n- id: %s\n- description: %s\n- tags: %s\n- content: %s\n- evidence: %s\n" % (
        c["id"], c["description"], ", ".join(c["tags"]), c["content"], c["evidence"])) + tmpl.split("- evidence: <evidence>\n")[1]


def sysprompt():
    t = rules("skill-evaluation")
    return t.split("---\n", 2)[2].lstrip()  # body only


def run_one(c):
    out = RUNS / f"{c}.jsonl"
    if out.exists() and '"type": "result"' in out.read_text().replace('"type":"result"', '"type": "result"'):
        d = [json.loads(l) for l in out.read_text().splitlines() if l.strip()]
        if d and d[-1].get("type") == "result" and not d[-1].get("is_error"):
            return
    cs = cands()[c]
    cfg = {"mcpServers": {"skillvolution": {"type": "stdio", "command": SV, "args": ["--db", str(VD / f"{c}.db"), "serve"],
                                              "env": {k: henv()[k] for k in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR")}}}}
    wd = WORK / "empty"; wd.mkdir(exist_ok=True)
    cmd = ["claude", "-p", "--model", "sonnet", "--restricted", "--strict-mcp-config", "--mcp-config", json.dumps(cfg),
           "--tools", "", "--allowedTools", "mcp__skillvolution__compare_candidate", "--permission-mode", "dontAsk", "--disallowedTools", ",".join("mcp__skillvolution__" + t for t in ("get_skill", "install_agent", "list_models", "publish_agent", "publish_skill", "report_skill_outcome", "search_agents", "search_skills", "usage_report")),
           "--no-session-persistence", "--disable-slash-commands", "--output-format", "stream-json", "--verbose",
           "--append-system-prompt", sysprompt()]
    for _ in range(3):
        t0 = time.time()
        r = subprocess.run(cmd, input=prompt(cs), capture_output=True, text=True, cwd=wd, timeout=900)
        lines = [json.loads(l) for l in r.stdout.splitlines() if l.strip().startswith("{")]
        out.write_text(r.stdout)
        (RUNS / f"{c}.wall").write_text(str(time.time() - t0))
        if lines and lines[-1].get("type") == "result" and not lines[-1].get("is_error"):
            return
        (RUNS / f"{c}.err{int(time.time())}").write_text(r.stderr[-2000:] + r.stdout[-2000:])
    print("ERRORED", c)


def run(only):
    cs = only or sorted(key())
    with ThreadPoolExecutor(4) as ex:
        list(ex.map(run_one, cs))


def parse_run(c):
    d = [json.loads(l) for l in (RUNS / f"{c}.jsonl").read_text().splitlines() if l.strip().startswith("{")]
    res = d[-1]
    calls, bodies, engines, final = [], False, set(), res.get("result", "")
    names = {}
    for m in d:
        if m.get("type") == "assistant":
            for b in m["message"]["content"]:
                if b.get("type") == "tool_use":
                    names[b["id"]] = b
                    calls.append(b)
                    if b["input"].get("bodies"): bodies = True
        if m.get("type") == "user":
            for b in m["message"].get("content", []):
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    txt = b["content"] if isinstance(b["content"], str) else "".join(x.get("text", "") for x in b["content"])
                    mm = re.search(r'"engine"\s*:\s*"(\w+)"', txt)
                    if mm: engines.add(mm.group(1))
    final = re.sub(r"(?m)^```[a-z]*\s*\n", "", final.strip()).strip()  # tolerate an answer wrapped in a code fence
    if final.endswith("```"): final = final[:-3].strip()
    return d, res, final, calls, bodies, engines


def parse_answer(final):
    ls = [l for l in final.strip().splitlines()]
    if len(ls) < 3: return None
    v, reason, third = ls[0].strip(), ls[1], ls[2].strip()
    if v not in ("keep global", "keep project", "discard"): return None
    m = re.fullmatch(r"(new|not worth keeping|(?:improves|duplicate) ([a-z0-9-]+))", third)
    if not m: return None
    kind = {"new": "new", "not worth keeping": "not-worth"}.get(m.group(1)) or third.split()[0]
    return {"verdict": v, "reason": reason, "third": third, "kind": kind, "id": m.group(2)}


def fields(final):
    m = re.search(r"\nid: (.*)\ndescription: (.*)\ntags: (.*)\nexpected_version: (.*)\ncompared_with: (.*)\ncontent:\n(.*)", final, re.S)
    return None if not m else dict(zip(("id", "description", "tags", "expected_version", "compared_with", "content"), (g.strip() if i < 5 else g for i, g in enumerate(m.groups()))))


def snippets(text):
    return set(re.findall(r"`([^`\n]+)`", text)) | {b.strip() for b in re.findall(r"```[^\n]*\n(.*?)```", text, re.S)}


def lang(c):
    t = c["description"] + " " + c["content"]
    return "es" if len(re.findall(r"\b(el|la|los|las|que|cuando|una|para|con|por|del)\b", t.lower())) > 8 else "en"


def score():
    k, cs = key(), cands()
    items = {i["id"]: i for i in json.load(open(DATA / "items.json")) if i["kind"] == "skill"}
    chk = json.load(open(VD / "check.json")) if (VD / "check.json").exists() else {}
    rows = []
    for c in sorted(k):
        if not (RUNS / f"{c}.jsonl").exists(): continue
        d, res, final, calls, bodies, engines = parse_run(c)
        a = parse_answer(final)
        row = {"case": c, "label": k[c]["label"], "origin": k[c]["origin"], "lang": lang(cs[c]),
               "decision_line": final.strip().splitlines()[0] if final.strip() else "", "verdict": a and a["verdict"], "reason": a and a["reason"],
               "third": a and a["third"], "kind": a and a["kind"], "answer_id": a and a["id"],
               "compare_called": any(b["name"].endswith("compare_candidate") for b in calls), "bodies_read": bodies,
               "other_tools": sorted({b["name"] for b in calls if not b["name"].endswith("compare_candidate")}), "engines": sorted(engines),
               "ids_compared": sorted({i for b in calls for i in (b["input"].get("bodies") or [])}),
               "cost": res.get("total_cost_usd"), "seconds": float((RUNS / f"{c}.wall").read_text()) if (RUNS / f"{c}.wall").exists() else None,
               "origin_listed": chk.get(c, {}).get("origin_listed"), "origin_sim": chk.get(c, {}).get("sim"), "final": final}
        lab = row["label"]
        row["unparsable"] = a is None
        row["kind_ok"] = bool(a) and a["kind"] == lab
        row["correct"] = row["kind_ok"] and (lab in ("new", "not-worth") or a["id"] == k[c]["origin"])
        row["right_kind_other_id"] = row["kind_ok"] and not row["correct"]
        f = fields(final) if a and a["verdict"].startswith("keep") else None
        fmt = {"three_lines": a is not None}
        if a and a["verdict"].startswith("keep"):
            fmt["fields"] = f is not None
            if f:
                fmt["desc_le_280"] = len(f["description"].encode()) <= 280
                pos = [f["content"].find(h) for h in HEADS]
                fmt["headings_in_order"] = all(p >= 0 for p in pos) and pos == sorted(pos) and all(re.search(r"(?m)^" + re.escape(h) + r"\s*$", f["content"]) for h in HEADS)
        row["format"] = fmt
        if row["correct"] and lab == "improves" and f:
            miss = [s for s in snippets(items[k[c]["origin"]]["content"]) if s not in f["content"]]
            row["missing_snippets"] = len(miss); row["missing_list"] = miss
        rows.append(row)
    json.dump(rows, open(f"{OUT}.json", "w"), indent=1, ensure_ascii=False)
    labs = ["new", "improves", "duplicate", "not-worth"]
    n = len(rows)
    L = [f"# Evaluator on candidates {A.set}, rules {NAME}\n", f"Cases scored: {n}. Model: sonnet via `claude -p`, one run per case.\n"]
    acc = sum(r["correct"] for r in rows) / max(n, 1)
    L.append(f"Overall accuracy: {sum(r['correct'] for r in rows)}/{n} = {acc:.1%} (bar >= 85%)")
    L.append(f"Right kind, other id: {sum(r['right_kind_other_id'] for r in rows)}; unparsable: {sum(r['unparsable'] for r in rows)}\n")
    L.append("## Confusion matrix (rows = label, columns = answer)\n")
    L.append("| label \\ answer | " + " | ".join(labs) + " | unparsable |\n|---|" + "---|" * 5)
    for l in labs:
        L.append(f"| {l} | " + " | ".join(str(sum(r["label"] == l and r["kind"] == a for r in rows)) for a in labs) + f" | {sum(r['label'] == l and r['unparsable'] for r in rows)} |")
    L.append("\n## Accuracy per label\n")
    for l in labs:
        s = [r for r in rows if r["label"] == l]
        L.append(f"- {l}: {sum(r['correct'] for r in s)}/{len(s)} (kind only: {sum(r['kind_ok'] for r in s)})")
    L.append("\n## Accuracy per language\n")
    for g in ("en", "es"):
        s = [r for r in rows if r["lang"] == g]
        if s: L.append(f"- {g}: {sum(r['correct'] for r in s)}/{len(s)}  (by label: " + ", ".join(f"{l} {sum(r['correct'] for r in s if r['label']==l)}/{sum(r['label']==l for r in s)}" for l in labs) + ")")
    dn = [r for r in rows if r["label"] in ("duplicate", "not-worth")]; ni = [r for r in rows if r["label"] in ("new", "improves")]
    keep = lambda r: (r["verdict"] or "").startswith("keep")
    q = [sum(r["verdict"] == "discard" for r in ni), len(ni)]; p = [sum(map(keep, dn)), len(dn)]
    L.append("\n## Bars (owner: good lessons lost <= 10%, weak ones published <= 25%)\n")
    L.append(f"- good lost (new/improves answered discard): {q[0]}/{q[1]}: {'PASS' if q[0] <= .10 * q[1] else 'FAIL'}")
    L.append(f"- weak published (not-worth/duplicate answered keep): {p[0]}/{p[1]}: {'PASS' if p[0] <= .25 * p[1] else 'FAIL'}")
    for g in sorted({str(k[r["case"]].get("gate")) for r in dn}):
        s = [r for r in dn if str(k[r["case"]].get("gate")) == g]
        L.append(f"  - gate {g}: published {sum(map(keep, s))}/{len(s)}")
    L.append("\n## Process\n")
    L.append(f"- compare_candidate called: {sum(r['compare_called'] for r in rows)}/{n}; bodies read: {sum(r['bodies_read'] for r in rows)}/{n}; engines seen in results: {sorted({e for r in rows for e in r['engines']})}; other tools used: {sorted({t for r in rows for t in r['other_tools']})}")
    L.append(f"- origin listed by compare_candidate (improves/duplicate): {sum(bool(r['origin_listed']) for r in rows if r['label'] in ('improves','duplicate'))}/{sum(r['label'] in ('improves','duplicate') for r in rows)}")
    L.append(f"- cost: ${sum(r['cost'] or 0 for r in rows):.2f}; run seconds (sum, 4 parallel): {sum(r['seconds'] or 0 for r in rows):.0f}")
    L.append("\n## Format compliance\n")
    kr = [r for r in rows if r["verdict"] and r["verdict"].startswith("keep")]
    L.append(f"- three lines as required: {sum(r['format']['three_lines'] for r in rows)}/{n}")
    L.append(f"- keeps with fields block: {sum(r['format'].get('fields', False) for r in kr)}/{len(kr)}; description <= 280 bytes: {sum(r['format'].get('desc_le_280', False) for r in kr)}/{len(kr)}; four headings in order: {sum(r['format'].get('headings_in_order', False) for r in kr)}/{len(kr)}")
    L.append("\n## Correct `improves`: origin snippets missing from merged content\n")
    for r in rows:
        if "missing_snippets" in r: L.append(f"- {r['case']} ({r['origin']}): {r['missing_snippets']} missing" + (": " + "; ".join(m[:60] for m in r["missing_list"][:5]) if r["missing_snippets"] else ""))
    L.append("\n## Wrong cases\n")
    for r in rows:
        if r["correct"]: continue
        L.append(f"### {r['case']}: label {r['label']}, origin {r['origin']}, gate {k[r['case']].get('gate')}, origin listed {r['origin_listed']}, origin similarity {r['origin_sim']}, {'right kind other id' if r['right_kind_other_id'] else 'unparsable' if r['unparsable'] else 'wrong kind'}")
        L.append("```text\n" + "\n".join(r["final"].strip().splitlines()[:3]) + "\n```")
    Path(f"{OUT}.report.md").write_text("\n".join(L) + "\n")
    print("\n".join(L[:30]))


if __name__ == "__main__":
    {"setup": setup, "check": check, "run": lambda: run(A.only), "score": score}[A.cmd]()
