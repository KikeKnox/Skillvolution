"""Rehearse a user's first day with an EMPTY vault and the real model: publish the 94 skills of
items.json through MCP, look for each rewrite of duplicates.v1.jsonl, run the calibration queries
through MCP and `hook prompt`, check privacy, kill the daemon, disable System 1.

Everything runs in a throwaway HOME (never the real one). Writes <work>/results.json and prints a summary.
Usage: python3 -I eval/scripts/from_zero.py [--work DIR] [--skip-build]
"""
import argparse
import json
import os
import queue
import shutil
import signal
import sqlite3
import statistics
import subprocess
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "eval-data"
MODEL = ("ibm-granite/granite-embedding-97m-multilingual-r2@d0638e6c9b1f30388df3fd3187951b547c422883")
MARKERS = {k: f"zqmark{k}{os.getpid()}x" for k in ("search", "hook", "cmpdesc", "cmpbody", "cmptag")}
EVIDENCE = ("Applied this lesson on a real task: the failure reproduced before the change, the procedure fixed it, "
            "and the verification step passed afterwards. Checked on two further runs.")
R = {}


def pct(xs, p):
    xs = sorted(xs)
    return round(xs[min(len(xs) - 1, int(p * len(xs)))], 3) if xs else None


class Mcp:
    """skillvolution serve over stdio, with a reader thread so a hang times out instead of blocking."""

    def __init__(self, env, cwd, binary):
        self.p = subprocess.Popen([binary, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, env=env, cwd=cwd)
        self.q, self.n, self.err = queue.Queue(), 0, []
        threading.Thread(target=lambda: [self.q.put(l) for l in self.p.stdout], daemon=True).start()
        threading.Thread(target=lambda: [self.err.append(l) for l in self.p.stderr], daemon=True).start()
        self.rpc("initialize", {"protocolVersion": "2025-06-18"})

    def rpc(self, method, params, timeout=120):
        self.n += 1
        t0 = time.time()
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        line = self.q.get(timeout=timeout)
        return json.loads(line), time.time() - t0

    def call(self, tool, args):
        """(is_error, parsed-or-text, seconds)"""
        resp, dt = self.rpc("tools/call", {"name": tool, "arguments": args})
        res = resp.get("result") or {"isError": True, "content": [{"text": json.dumps(resp.get("error"))}]}
        text = res["content"][0]["text"]
        if res.get("isError"):
            return True, text, dt
        return False, json.loads(text), dt

    def close(self):
        self.p.kill()
        self.p.wait()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", default=None, help="default: a fresh temp dir")
    ap.add_argument("--skip-build", action="store_true")
    a = ap.parse_args()
    work = Path(a.work or tempfile.mkdtemp(prefix="sv-from-zero-"))
    shutil.rmtree(work, ignore_errors=True)
    home, repo = work / "h", work / "r"
    for d in (home, repo, home / "c", home / "d", home / "k", home / "s", home / "x"):
        d.mkdir(parents=True)
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    env = {k: v for k, v in os.environ.items() if k not in ("SKILLVOLUTION_DB", "CLAUDE_PROJECT_DIR")}
    env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / "c"), XDG_DATA_HOME=str(home / "d"),
               XDG_CACHE_HOME=str(home / "k"), XDG_STATE_HOME=str(home / "s"), XDG_RUNTIME_DIR=str(home / "x"))
    if not a.skip_build:  # cargo needs the normal HOME
        subprocess.run(["cargo", "build", "--release", "--locked", "--bin", "skillvolution"], cwd=ROOT, check=True)
        subprocess.run(["cargo", "build", "--release", "--locked", "-p", "skillvolution-system1"], cwd=ROOT, check=True)
    sv, daemon = str(ROOT / "target/release/skillvolution"), str(ROOT / "target/release/skillvolution-system1")
    vault = home / ".skillvolution" / "skills.db"

    def cli(*args, stdin=None, cwd=repo):
        t0 = time.time()
        r = subprocess.run([sv, *args], input=stdin, capture_output=True, text=True, env=env, cwd=cwd, timeout=300)
        return r, time.time() - t0

    # 1. install with the local model, nothing downloaded
    mdir = home / ".skillvolution/system1/models" / MODEL
    mdir.parent.mkdir(parents=True)
    shutil.copytree(DATA / "models/granite", mdir)
    r, dt = cli("system1", "install", "--from", daemon)
    R["install"] = {"rc": r.returncode, "seconds": round(dt, 1), "out": (r.stdout + r.stderr)[-800:]}
    R["status"] = cli("system1", "status")[0].stdout
    d = cli("doctor")[0]
    R["doctor"] = (d.stdout + d.stderr)[-1500:]
    print("install:", R["install"], "\nstatus:", R["status"], "\ndoctor:", R["doctor"])

    mcp = Mcp(env, repo, sv)

    # 3. empty vault
    sq = lambda q, **kw: mcp.call("search_skills", {"query": q, "limit": 100, **kw})
    R["empty"] = {"search": sq("Use when a flaky test fails only in CI because of timing")[1],
                  "compare": mcp.call("compare_candidate", {"id": "empty-probe", "description": "Use when testing an empty vault",
                                                            "content": "## When to use\nx\n## Procedure\ny\n## Pitfalls\nz\n## Verification\nw"})[1]}
    print("empty:", json.dumps(R["empty"])[:600])

    # 4. publish the 94 skills
    items = [i for i in json.load(open(DATA / "items.json")) if i["kind"] == "skill"]
    HEAD = ["## when to use", "## procedure", "## pitfalls", "## verification"]
    pubs = []
    for it in items:
        row = {"id": it["id"]}
        args = {"id": it["id"], "description": it["description"], "tags": it["tags"], "content": it["content"],
                "evidence": EVIDENCE, "expected_version": 0, "scope": "global", "verdict": "keep global",
                "verdict_reason": "Distinct from the vault: no existing skill covers this cause and fix."}
        for attempt in range(4):
            err, out, dt = mcp.call("publish_skill", args)
            row.setdefault("calls", []).append({"err": err, "s": round(dt, 2), "out": out if err else "ok"})
            if not err:
                break
            if "resembles the existing skill" in out and "compared_with" not in args:
                row["refused_resembling"] = out
                _, cmp, cdt = mcp.call("compare_candidate", {k: args[k] for k in ("id", "description", "tags", "content")})
                row["compare"] = {"engine": cmp["engine"], "n": len(cmp["matches"]), "s": round(cdt, 2),
                                  "top": [(m["id"], m.get("similarity")) for m in cmp["matches"][:3]]}
                args["compared_with"] = [m["id"] for m in cmp["matches"]]
            elif "not start with" in out or "Use when" in out and "description" in out:
                row["adapted_description"] = True
                args["description"] = ("Use when " + args["description"][0].lower() + args["description"][1:])[:280]
            elif "##" in out or "heading" in out:
                row["adapted_content"] = True
                args["content"] += "\n\n## When to use\nSee above.\n\n## Procedure\nSee above.\n\n## Pitfalls\nSee above.\n\n## Verification\nSee above."
            else:
                break
        row["ok"] = not err
        if not err:
            _, s, sdt = sq(it["description"])  # does System 1 answer right away?
            ids = [x["id"] for x in s["skills"]]
            row["after"] = {"engine": s.get("engine"), "rank": ids.index(it["id"]) if it["id"] in ids else None,
                            "n": len(ids), "s": round(sdt, 2)}
        pubs.append(row)
    R["publish"] = pubs
    print("published ok:", sum(p["ok"] for p in pubs), "/", len(pubs))

    # 5. duplicates against the full vault
    dups = []
    for line in open(DATA / "duplicates.v1.jsonl"):
        row = json.loads(line)
        for lang in ("en", "es"):
            c = row[lang]
            err, out, dt = mcp.call("compare_candidate", {"id": f"dup-{row['origin']}-{lang}"[:64].rstrip("-"),
                                    "description": c["description"][:280], "tags": c["tags"][:8], "content": c["content"]})
            if err:
                dups.append({"origin": row["origin"], "lang": lang, "change": row["change"], "error": out})
                continue
            ids = [m["id"] for m in out["matches"]]
            dups.append({"origin": row["origin"], "lang": lang, "change": row["change"], "engine": out["engine"],
                         "pos": ids.index(row["origin"]) if row["origin"] in ids else None, "n": len(ids), "s": round(dt, 2),
                         "sim": [m.get("similarity") for m in out["matches"][:2]]})
    R["dups"] = dups
    ok = [d for d in dups if "error" not in d]
    found = [d for d in ok if d["pos"] is not None]
    print("dups:", len(dups), "errors", len(dups) - len(ok), "origin listed", len(found),
          "mean others", round(statistics.mean(d["n"] - (d["pos"] is not None) for d in ok), 2) if ok else None,
          "pos0", sum(d["pos"] == 0 for d in found), "engines", {e: sum(d["engine"] == e for d in ok) for e in {d["engine"] for d in ok}},
          "p50/p95", pct([d["s"] for d in ok], .5), pct([d["s"] for d in ok], .95))

    # 6. bodies for five rewrites
    R["bodies"] = []
    for line in list(open(DATA / "duplicates.v1.jsonl"))[::19][:5]:
        row = json.loads(line)
        c = row["en"]
        err, out, dt = mcp.call("compare_candidate", {"id": "bodies-probe", "description": c["description"][:280], "tags": c["tags"][:8],
                                                      "content": c["content"], "bodies": [row["origin"]]})
        b = None if err else out["bodies"][0]
        R["bodies"].append({"origin": row["origin"], "change": row["change"], "err": out if err else None, "s": round(dt, 2),
                            "missing": b and b["missing"], "body_len": b and len(b["content"]), "cand_len": len(c["content"])})

    # 7. recommendations
    gold = json.load(open(DATA / "gold.v1.json"))
    qs = [json.loads(l) for l in open(DATA / "calibration.v1.jsonl")]
    qs = [q for q in qs if gold[q["qid"]]["gold"] is not None]
    mc = []
    for q in qs:
        err, out, dt = sq(q["query"][:512])
        mc.append({"qid": q["qid"], "lang": q["lang"], "err": out if err else None, "engine": None if err else out.get("engine"),
                   "ids": [] if err else [s["id"] for s in out["skills"]], "scores": [] if err else [s.get("score") for s in out["skills"]], "s": dt})
    R["mcp"] = mc
    byq = {m["qid"]: m for m in mc}
    pos = [q for q in qs if gold[q["qid"]]["gold"]]
    neg = [q for q in qs if not gold[q["qid"]]["gold"]]
    exact = lambda q: set(byq[q["qid"]]["ids"]) == set(gold[q["qid"]]["gold"])
    allret = lambda q: set(gold[q["qid"]]["gold"]) <= set(byq[q["qid"]]["ids"])
    R["mcp_summary"] = {"queries": len(qs), "pos": len(pos), "neg": len(neg),
                        "exact_set_all": round(sum(map(exact, qs)) / len(qs), 3), "exact_set_pos": round(sum(map(exact, pos)) / len(pos), 3),
                        "gold_all_returned_pos": round(sum(map(allret, pos)) / len(pos), 3),
                        "neg_with_any_return": sum(bool(byq[q["qid"]]["ids"]) for q in neg),
                        "neg_returned_total": sum(len(byq[q["qid"]]["ids"]) for q in neg),
                        "extra_ids_on_pos_mean": round(statistics.mean(len(set(byq[q["qid"]]["ids"]) - set(gold[q["qid"]]["gold"])) for q in pos), 2),
                        "p50": pct([m["s"] for m in mc], .5), "p95": pct([m["s"] for m in mc], .95),
                        "engines": {e: sum(m["engine"] == e for m in mc) for e in {m["engine"] for m in mc}},
                        "errors": sum(bool(m["err"]) for m in mc)}
    print("mcp:", R["mcp_summary"])

    # the same, by language: what a positive query gets back, how many negatives get anything, suggestions per query
    by_lang = {}
    for lang in ("es", "en", "mix"):
        lp = [q for q in pos if q["lang"] == lang]
        ln = [q for q in neg if q["lang"] == lang]
        lq = lp + ln
        ret = lambda q: set(byq[q["qid"]]["ids"])
        gl = lambda q: set(gold[q["qid"]]["gold"])
        counts = lambda q: len(byq[q["qid"]]["ids"])
        by_lang[lang] = {
            "pos": len(lp), "empty": sum(not ret(q) for q in lp),
            "exact": sum(ret(q) == gl(q) for q in lp),
            "all_gold_plus_extras": sum(gl(q) < ret(q) for q in lp),
            "partial": sum(bool(ret(q) & gl(q)) and not gl(q) <= ret(q) for q in lp),
            "wrong_only": sum(bool(ret(q)) and not ret(q) & gl(q) for q in lp),
            "neg": len(ln), "neg_with_any": sum(bool(ret(q)) for q in ln),
            "mean_suggestions": round(statistics.mean(map(counts, lq)), 2) if lq else None,
            "max_suggestions": max(map(counts, lq)) if lq else None}
    R["mcp_by_lang"] = by_lang
    print("mcp by language:", json.dumps(by_lang))

    # hook prompt, 30 queries (10 per language), not started by the hook: the MCP-started daemon is up
    pick = []
    for lang in ("en", "es", "mix"):
        pool = [q for q in qs if q["lang"] == lang]
        pick += pool[:: max(1, len(pool) // 10)][:10]
    hk = []
    db = sqlite3.connect(f"file:{vault}?mode=ro", uri=True)
    for q in pick:
        last = db.execute("SELECT coalesce(max(id),0) FROM events").fetchone()[0]
        r, dt = cli("hook", "prompt", stdin=json.dumps({"prompt": q["query"], "session_id": "fz"}))
        ev = db.execute("SELECT data FROM events WHERE id>? AND kind='suggest'", (last,)).fetchall()
        eng = json.loads(ev[0][0]).get("engine") if ev else None
        ids = []
        if r.stdout.strip():
            ctx = json.loads(r.stdout)["hookSpecificOutput"]["additionalContext"]
            ids = [l[2:].split(" ")[0] for l in ctx.splitlines() if l.startswith("- ")]
        hk.append({"qid": q["qid"], "lang": q["lang"], "engine": eng, "ids": ids, "s": dt, "rc": r.returncode, "stderr": r.stderr[:200],
                   "same_as_mcp": set(ids) == set(byq[q["qid"]]["ids"]), "hook_exact": set(ids) == set(gold[q["qid"]]["gold"])})
    R["hook"] = hk
    R["hook_summary"] = {"n": len(hk), "engines": {str(e): sum(h["engine"] == e for h in hk) for e in {h["engine"] for h in hk}},
                         "agree_with_mcp": sum(h["same_as_mcp"] for h in hk), "hook_exact_vs_gold": sum(h["hook_exact"] for h in hk),
                         "p50": pct([h["s"] for h in hk], .5), "p95": pct([h["s"] for h in hk], .95), "nonzero_rc": sum(h["rc"] != 0 for h in hk)}
    print("hook:", R["hook_summary"])

    # 8. privacy: markers in a search query, a hook prompt and a compared candidate
    sq(f"how to fix {MARKERS['search']} in rust")
    cli("hook", "prompt", stdin=json.dumps({"prompt": f"please debug {MARKERS['hook']} in my docker compose setup", "session_id": "fz"}))
    mcp.call("compare_candidate", {"id": "marker-probe", "description": f"Use when {MARKERS['cmpdesc']} breaks the build", "tags": [MARKERS["cmptag"]],
                                   "content": f"## When to use\n{MARKERS['cmpbody']}\n## Procedure\na\n## Pitfalls\nb\n## Verification\nc"})
    # 9a. kill the daemon mid-session
    def daemon_pids():
        out = []
        for p in Path("/proc").glob("[0-9]*"):
            try:
                if os.readlink(p / "exe").startswith(str(home)):
                    out.append(int(p.name))
            except OSError:
                pass
        return out
    pids = daemon_pids()
    for pid in pids:
        os.kill(pid, signal.SIGKILL)
    time.sleep(1)
    cand = items[3]
    kill = {"killed": pids}
    for label in ("search", "compare", "search2", "compare2"):
        if label.startswith("search"):
            err, out, dt = sq(cand["description"])
            kill[label] = {"err": err, "engine": None if err else out.get("engine"), "top": None if err else [s["id"] for s in out["skills"][:2]], "s": round(dt, 2)}
        else:
            err, out, dt = mcp.call("compare_candidate", {"id": "kill-probe", "description": cand["description"], "tags": cand["tags"], "content": cand["content"]})
            kill[label] = {"err": err, "engine": None if err else out["engine"], "n": None if err else len(out["matches"]), "s": round(dt, 2)}
    kill["daemon_back"] = bool(daemon_pids())
    R["kill"] = kill
    print("kill:", kill)

    # 9b. disable, then the same session and a fresh one
    R["disable"] = {"cli": cli("system1", "disable")[0].stdout.strip()}
    for who, m in (("same_session", mcp), ("new_session", None)):
        if m is None:
            mcp.close()
            for pid in daemon_pids():
                os.kill(pid, signal.SIGKILL)
            m = Mcp(env, repo, sv)
        err, out, dt = m.call("search_skills", {"query": cand["description"], "limit": 100})
        err2, out2, dt2 = m.call("compare_candidate", {"id": "off-probe", "description": cand["description"], "tags": cand["tags"], "content": cand["content"]})
        R["disable"][who] = {"search_engine": None if err else out.get("engine"), "search_n": None if err else len(out["skills"]), "search_s": round(dt, 2),
                             "compare_engine": None if err2 else out2["engine"], "compare_n": None if err2 else len(out2["matches"]), "compare_s": round(dt2, 2),
                             "errs": [out if err else None, out2 if err2 else None]}
        if m is not mcp:
            m.close()
    print("disable:", R["disable"])
    mcp.close()
    for pid in daemon_pids():
        os.kill(pid, signal.SIGTERM)
    time.sleep(1)
    for pid in daemon_pids():
        os.kill(pid, signal.SIGKILL)

    # 8b. scan the whole temp home (the model file is skipped by name only for speed: it cannot hold them)
    leaks = {}
    for f in home.rglob("*"):
        if f.is_file() and not f.is_symlink() and f.name != "model.safetensors":
            data = f.read_bytes()
            for k, m in MARKERS.items():
                if m.encode() in data:
                    leaks.setdefault(k, []).append(str(f.relative_to(home)))
    R["privacy"] = {"markers": MARKERS, "leaks": leaks, "files": sorted(str(f.relative_to(home)) for f in (home / ".skillvolution").iterdir())}
    print("privacy leaks:", leaks)

    # 10. cleanup
    left = daemon_pids()
    out = work / "results.json"
    json.dump(R, open(out, "w"), indent=1, default=str)
    shutil.rmtree(home)
    shutil.rmtree(repo)
    print("processes left:", left, "| home removed:", not home.exists(), "| results:", out)


if __name__ == "__main__":
    main()
