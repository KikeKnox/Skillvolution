// skillvolution-managed:opencode-plugin
// Skillvolution for OpenCode: injects the vault catalog, plus a fixed reminder to
// search the vault (the same text every turn; the user's message is never read), into the system prompt and, once a turn
// that did work (file edits or get_skill loads) ends without a report or
// publication, adds a review reminder to the system prompt of the following
// turns until the work is reviewed. It never prompts the session itself, so no extra turn is spent.
// Delegations and fired reminders are recorded in the local telemetry through the binary.
// One default export loads in both plugin systems: OpenCode 1.x calls `server`
// (its hooks object), OpenCode 2.x calls `setup` (hooks registered on its context)
// and ignores the other key.
// Setup rewrites this file on install; local edits will be overwritten.
import { execFile } from "node:child_process";
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const BIN = __SKILLVOLUTION_BIN__;
const DB = __SKILLVOLUTION_DB__;
// The project scope key for a project-mode setup; null for a global (per-user)
// setup, where the running MCP server's project is detected from cwd instead.
const PROJECT_KEY = __SKILLVOLUTION_PROJECT_KEY__;

// Keep in sync with STOP_REASON in src/hook.rs (a test in src/setup/plugin.rs
// checks that this literal matches it exactly).
const REVIEW_REMINDER =
  "Skillvolution review: you edited files, loaded vault skills, or delegated to vault agents since the last review. Follow the Report and Reflect steps of the evolution skill now: first call report_skill_outcome for every skill you loaded with get_skill and every vault agent you delegated to (helped, failed with the wrong step, or not_applicable); then, for any candidate lesson that meets every lesson criterion, dispatch a fresh subagent that follows the skill-evaluation skill now (agent-evaluation for an agent) — do not ask the user first — to judge it (global scope, project scope, or discard), then call publish_skill (publish_agent for an agent) with the verdict and its reason. If there is nothing to report or evaluate, your reply must be empty: output no text at all, not even a confirmation, because your previous message already answered the user and anything you write now replaces it.";

// Keep in sync with PROMPT_REMINDER in src/hook/mod.rs (a test in src/setup/plugin.rs
// checks that this literal matches it exactly).
const PROMPT_REMINDER =
  "Skillvolution: if this task is not trivial, first call search_skills (query in English, as the tool asks) and get_skill any clear match; before delegating to a subagent, call search_agents.";

// OpenCode built-in tool ids that edit files: 1.x has edit, write, multiedit, patch
// and apply_patch; 2.x has edit, write and patch.
const WORK_TOOLS = new Set(["edit", "write", "multiedit", "patch", "apply_patch"]);
// The shell tool: a command that writes files (writesFiles) is work too.
const SHELL_TOOLS = new Set(["bash"]);

// shell-heuristic:start — a copy of src/clients/shell.rs (a test in src/clients/mod.rs
// runs it with node on the Rust tests' commands and checks these lists).
const WRITING_COMMANDS = new Set(["rm", "mv", "cp", "touch", "mkdir", "rmdir", "tee", "patch", "truncate", "ln", "dd", "install", "unzip", "rsync"]);
const WRITING_GIT = new Set(["apply", "am", "commit", "checkout", "switch", "restore", "reset", "merge", "rebase", "cherry-pick", "revert", "stash", "pull", "rm", "mv"]);
const WRITING_CMDLETS = new Set(["set-content", "add-content", "out-file", "new-item", "remove-item", "move-item", "copy-item", "rename-item"]);
const SHELL_PREFIXES = new Set(["sudo", "env", "command", "exec", "time", "nohup", "xargs"]);

function redirectsToFile(command) {
  const chars = [...command];
  let single = false;
  let double = false;
  for (let i = 0; i < chars.length; i++) {
    const c = chars[i];
    if (c === "\\" && !single) {
      i++;
    } else if (c === "'" && !double) {
      single = !single;
    } else if (c === '"' && !single) {
      double = !double;
    } else if (c === ">" && !single && !double) {
      const before = i > 0 ? chars[i - 1] : undefined;
      let j = i + 1;
      if (chars[j] === ">") j++;
      const next = chars[j];
      const arrow = before === "-" || before === "=" || next === "=";
      if (!arrow && next !== "&" && next !== "(") {
        const target = chars.slice(j).join("").trimStart().split(/\s/)[0];
        if (target && !target.startsWith("/dev/")) return true;
      }
      i = j - 1;
    }
  }
  return false;
}

function segmentWrites(words) {
  let rest = words;
  while (rest.length) {
    const first = rest[0];
    const assignment = first.includes("=") && !first.startsWith("-");
    if (assignment || SHELL_PREFIXES.has(first) || (first.startsWith("-") && rest.length < words.length)) {
      rest = rest.slice(1);
    } else break;
  }
  if (!rest.length) return false;
  const [first, ...args] = rest;
  const name = first.split(/[/\\]/).pop();
  if (WRITING_COMMANDS.has(name) || WRITING_CMDLETS.has(name.toLowerCase())) return true;
  if (name === "sed" || name === "perl") {
    return args.some((a) => a === "--in-place" || a.startsWith("--in-place=") || (a.startsWith("-") && !a.startsWith("--") && a.includes("i")));
  }
  if (name === "git") {
    for (let k = 0; k < args.length; k++) {
      const a = args[k];
      if (["-C", "-c", "--git-dir", "--work-tree", "--namespace"].includes(a)) k++;
      else if (!a.startsWith("-")) return WRITING_GIT.has(a);
    }
    return false;
  }
  if (name === "find") return args.some((a) => a === "-delete" || a === "-exec" || a === "-execdir");
  return false;
}

function writesFiles(command) {
  if (typeof command !== "string") return false;
  if (redirectsToFile(command)) return true;
  return command
    .split(/[\n;&|()`]/)
    .map((s) => s.split(/\s+/).filter(Boolean))
    .some((words) => words.length > 0 && segmentWrites(words));
}
// shell-heuristic:end
// The delegation tool and its agent field: `task`/`subagent_type` in 1.x,
// `subagent`/`agent` in 2.x.
const DELEGATION_TOOLS = { task: "subagent_type", subagent: "agent" };
// MCP tools are exposed as `<server>_<tool>`, so match by substring.
const REVIEW_TOOLS = ["publish_skill", "publish_agent", "report_skill_outcome"];
// Loading a vault skill is work too: its outcome must be reported.
const LOAD_TOOL = "get_skill";

// Session-keyed maps are pruned on session.deleted, but a long-running
// `opencode serve` can outlive that event for some sessions; capping every
// map bounds their growth regardless.
const MAX_TRACKED_SESSIONS = 500;

// The installed version of the agent file generated by `skillvolution agents add` for `id`,
// in this project (`root`: the repository root, where `agents add` writes) or in the
// per-user OpenCode directory, or null when there is none: delegating to one is work
// whose outcome is owed, like a get_skill load. The `sv-` prefix is reserved and has no vault row.
const managedAgentVersion = (root, id) => {
  if (typeof id !== "string" || !/^[a-z0-9][a-z0-9-]*$/.test(id) || id.startsWith("sv-")) return null;
  const globalDir = join(process.env.XDG_CONFIG_HOME || join(homedir(), ".config"), "opencode", "agents");
  // An optional `:model=<model>` pin (install_agent with a model) follows the hash.
  const marker = new RegExp(`^<!-- skillvolution-managed:agent:${id}:v(\\d+):[0-9a-f]{8}(?::model=\\S+)? -->$`);
  for (const dir of [join(root, ".opencode", "agents"), globalDir]) {
    try {
      // Same strict form as the Rust side: the marker is the line right after the
      // frontmatter's closing `---`, and its id equals the file stem.
      const text = readFileSync(join(dir, `${id}.md`), "utf8").replace(/^\uFEFF/, "");
      const lines = text.split(/\r?\n/).map((line) => line.trimEnd());
      if (lines[0] !== "---") continue;
      const close = lines.indexOf("---", 1);
      if (close < 0) continue;
      const match = marker.exec(lines[close + 1] ?? "");
      if (match) return match[1];
    } catch {}
  }
  return null;
};

// The reminder, naming the delegated vault agents to report (same format as `hook stop`).
const reminderFor = (delegated) =>
  delegated?.size
    ? `${REVIEW_REMINDER}\nDelegated vault agents to report: ${[...delegated].map(([id, v]) => `${id} v${v}`).join(", ")}.`
    : REVIEW_REMINDER;

// Session state shared by both plugin systems: what each session's next system
// prompt gets (catalog, search reminder, review reminder) and the work that earns the
// reminder. `directory` is where the session runs (the binary detects the project
// from it), `agentRoot` the repository root where project agents live, `getParent`
// resolves a session's parent id (undefined for a top-level session) and `log`
// reports a failure that is otherwise swallowed.
const createTracker = ({ directory, agentRoot, getParent, log }) => {
  const catalogs = new Map(); // sessionID -> Promise<string>
  const reminders = new Map(); // sessionID -> Promise<string>
  const sessions = new Map(); // sessionID -> { worked, remind, delegated: id -> version }
  const parents = new Map(); // sessionID -> Promise<parentID | undefined>
  const capped = (map) => {
    while (map.size > MAX_TRACKED_SESSIONS) map.delete(map.keys().next().value);
  };
  const state = (id) => {
    if (!sessions.has(id)) {
      sessions.set(id, { worked: false, remind: false, delegated: new Map() });
      capped(sessions);
    }
    return sessions.get(id);
  };

  // The binary detects the project from cwd; a CLAUDE_PROJECT_DIR inherited
  // from an enclosing Claude Code would override that, so drop it.
  const env = { ...process.env };
  delete env.CLAUDE_PROJECT_DIR;

  // session-start prints Claude Code's hookSpecificOutput JSON;
  // older binaries printed the catalog as plain text.
  const contextText = (stdout) => {
    try {
      const context = JSON.parse(stdout)?.hookSpecificOutput?.additionalContext;
      if (typeof context === "string") return context.trim();
    } catch {}
    return stdout.trim();
  };

  // The catalog (skills and the agents block) comes from the binary, the single
  // source for every client; `--client opencode` lists OpenCode's agents. A subagent
  // session (`subagent`) gets the skills only: a vault agent running there must not be
  // invited to delegate, and its parent already ran the agent upkeep.
  const loadCatalog = (sessionID, subagent) =>
    new Promise((resolve) => {
      const args = ["--db", DB, "hook", "session-start", "--client", "opencode"];
      if (subagent) args.push("--subagent");
      if (PROJECT_KEY) args.push("--project", PROJECT_KEY);
      const options = { cwd: directory, env, timeout: 15000 };
      execFile(BIN, args, options, (error, stdout) => {
        if (error) {
          log("warn", `catalog unavailable: ${error.message}`);
          // Don't cache the failure: retry on the next turn instead of an
          // empty catalog for the rest of the session.
          catalogs.delete(sessionID);
          return resolve("");
        }
        resolve(contextText(stdout));
      });
    });

  // `hook delegation` and `hook reminder` record a telemetry event for OpenCode from
  // the JSON on their stdin. Fire and forget: a failure only loses that event.
  const record = (hook, payload) => {
    try {
      const args = ["--db", DB, "hook", hook, "--client", "opencode"];
      if (PROJECT_KEY) args.push("--project", PROJECT_KEY);
      const options = { cwd: directory, env, timeout: 15000 };
      const child = execFile(BIN, args, options, (error) => {
        if (error) log("warn", `${hook} event not recorded: ${error.message}`);
      });
      child.stdin?.on("error", () => {});
      child.stdin?.end(JSON.stringify(payload));
    } catch (error) {
      log("warn", `${hook} event not recorded: ${error?.message ?? error}`);
    }
  };

  // Subagent sessions hand their work and reviews to the parent:
  // flags always live on the top-level session so delegated edits still get
  // reviewed and subagent context is never polluted with the reminder.
  const parentOf = (id) => {
    if (!parents.has(id)) {
      parents.set(
        id,
        Promise.resolve()
          .then(() => getParent(id))
          .catch(() => undefined),
      );
      capped(parents);
    }
    return parents.get(id);
  };
  const ownerOf = async (id) => (await parentOf(id)) ?? id;

  return {
    // The texts to add to `sessionID`'s system prompt for this model request.
    system: async (sessionID) => {
      if (!catalogs.has(sessionID)) {
        catalogs.set(
          sessionID,
          parentOf(sessionID).then((parent) => loadCatalog(sessionID, parent !== undefined)),
        );
        capped(catalogs);
      }
      const texts = [];
      const catalog = await catalogs.get(sessionID);
      if (catalog) texts.push(catalog);
      const reminder = await reminders.get(sessionID);
      if (reminder) texts.push(reminder);
      const pending = sessions.get(sessionID);
      if (pending?.remind) texts.push(reminderFor(pending.delegated));
      return texts;
    },

    // A new user message: this turn's system prompt gets the fixed search reminder.
    // Only whether there is a message matters, never its text. Subagent sessions get
    // none (their prompt is the parent's delegation).
    message: (sessionID, text) => {
      if (!text) {
        reminders.delete(sessionID);
        return;
      }
      reminders.set(
        sessionID,
        parentOf(sessionID)
          .then((parent) => (parent ? "" : PROMPT_REMINDER))
          .catch(() => ""),
      );
      capped(reminders);
    },

    // A finished tool call: file edits, skill loads and delegations to managed
    // agents are work; a report or publication reviews it.
    toolDone: async (tool, sessionID, args) => {
      if (typeof tool !== "string" || !sessionID) return;
      const owner = await ownerOf(sessionID);
      const s = state(owner);
      if (WORK_TOOLS.has(tool) || (SHELL_TOOLS.has(tool) && writesFiles(args?.command))) s.worked = true;
      // A subagent's own loads and reports are about its skills, not the parent's: only
      // its file edits count toward the parent, so its reports never mark the parent
      // reviewed and the delegation itself still gets reported.
      if (sessionID !== owner) return;
      if (tool.endsWith(LOAD_TOOL)) s.worked = true;
      if (Object.hasOwn(DELEGATION_TOOLS, tool)) {
        const id = args?.[DELEGATION_TOOLS[tool]];
        // Every delegation is recorded (the binary tells vault and other
        // agents apart), like the Claude Code Stop hook does.
        if (typeof id === "string" && id) {
          const delegation = { agent: id, session: sessionID };
          if (typeof args?.model === "string") delegation.model = args.model;
          record("delegation", delegation);
        }
        const version = managedAgentVersion(agentRoot, id);
        if (version !== null) {
          s.worked = true;
          s.delegated.set(id, version);
        }
      }
      if (REVIEW_TOOLS.some((name) => tool.includes(name))) {
        s.worked = false;
        s.remind = false;
        s.delegated.clear();
      }
    },

    // A session's turn ended ("idle": done, "error": failed or aborted) or the
    // session was deleted.
    sessionEvent: async (kind, sessionID) => {
      if (kind === "deleted") {
        sessions.delete(sessionID);
        catalogs.delete(sessionID);
        reminders.delete(sessionID);
        parents.delete(sessionID);
        return;
      }
      // A subagent's own idle/error fires mid-parent-turn; only the top-level
      // session's events should judge and reset the shared flags.
      if (await parentOf(sessionID)) return;
      const s = sessions.get(sessionID);
      if (!s) return;
      // Reviews clear `worked` as they happen, so work still pending at idle was
      // done after the last review (same ordering as the Stop hook) and earns a
      // reminder on the following turns. Error: aborted or failed turns are not
      // reviewed; a pending reminder survives either way.
      if (kind === "idle" && s.worked) {
        s.remind = true;
        record("reminder", { session: sessionID });
      } else if (!s.remind) s.delegated.clear();
      s.worked = false;
    },
  };
};

// A throwing hook can break the OpenCode session: log and carry on instead.
const guarded = (log, name, fn) => async (...args) => {
  try {
    return await fn(...args);
  } catch (error) {
    log("warn", `${name} failed: ${error?.message ?? error}`);
  }
};

// OpenCode 1.x session events and the turn outcome each one reports.
const V1_EVENTS = { "session.idle": "idle", "session.error": "error", "session.deleted": "deleted" };

// OpenCode 1.x: the plugin function, returning its hooks.
const server = async ({ client, directory, worktree }) => {
  const log = (level, message) => {
    try {
      client.app.log({ body: { service: "skillvolution", level, message } })?.catch?.(() => {});
    } catch {}
  };
  const tracker = createTracker({
    directory,
    // OpenCode reports worktree "/" when the project is not a git repository.
    agentRoot: worktree && worktree !== "/" ? worktree : directory,
    getParent: (id) => client.session.get({ path: { id } }).then(({ data }) => data?.parentID),
    log,
  });
  const safe = (name, fn) => guarded(log, name, fn);
  let warnedMissingSessionID = false;

  return {
    "experimental.chat.system.transform": safe("system.transform", async ({ sessionID }, output) => {
      if (!sessionID) {
        // e.g. agent generation outside a session: nothing to key the
        // catalog cache or review state on, so this call is skipped.
        if (!warnedMissingSessionID) {
          warnedMissingSessionID = true;
          console.error("skillvolution: chat.system.transform called without a sessionID; catalog and review reminder skipped for this call");
        }
        return;
      }
      output.system.push(...(await tracker.system(sessionID)));
    }),

    "chat.message": safe("chat.message", async ({ sessionID }, output) => {
      if (!sessionID) return;
      const text = (output?.parts ?? [])
        .filter((part) => part?.type === "text" && !part.synthetic && typeof part.text === "string")
        .map((part) => part.text)
        .join("\n")
        .trim();
      tracker.message(sessionID, text);
    }),

    "tool.execute.after": safe("tool.execute.after", ({ tool, sessionID, args }, output) =>
      tracker.toolDone(tool, sessionID, args ?? output?.args),
    ),

    // Fire-and-forget: awaiting the parent lookup here would hold up event
    // delivery for unrelated sessions.
    event: ({ event }) => {
      try {
        const sessionID = event.properties?.sessionID ?? event.properties?.info?.id;
        const kind = V1_EVENTS[event.type];
        if (!sessionID || !kind) return;
        void tracker.sessionEvent(kind, sessionID).catch((error) => log("warn", `event handling failed: ${error?.message}`));
      } catch {}
    },
  };
};

// OpenCode 2.x session events (payload in `data`) and the turn outcome each one
// reports: an execution that succeeded is an idle turn.
const V2_EVENTS = {
  "session.execution.succeeded": "idle",
  "session.execution.failed": "error",
  "session.execution.interrupted": "error",
  "session.deleted": "deleted",
};

// OpenCode 2.x: registers the hooks on the plugin context; the returned
// cleanup ends the event subscription when the plugin unloads.
const setup = async (context) => {
  // 2.x plugins get no log API; stderr reaches OpenCode's own log.
  const log = (level, message) => console.error(`skillvolution: ${level}: ${message}`);
  const directory = context.location.directory;
  const root = context.location.project?.directory;
  const tracker = createTracker({
    directory,
    agentRoot: root && root !== "/" ? root : directory,
    getParent: (id) => context.session.get({ sessionID: id }).then((info) => info?.parentID),
    log,
  });
  const safe = (name, fn) => guarded(log, name, fn);

  await context.session.hook(
    "context",
    safe("session.context", async (event) => {
      if (!event?.sessionID || !Array.isArray(event.system)) return;
      for (const text of await tracker.system(event.sessionID)) event.system.push({ type: "text", text });
    }),
  );
  await context.session.hook(
    "prompt",
    safe("session.prompt", (event) => {
      if (!event?.sessionID) return;
      const text = event.prompt?.text;
      tracker.message(event.sessionID, typeof text === "string" ? text.trim() : "");
    }),
  );
  // A failed call (an unknown agent, a rejected edit) did no work.
  await context.tool.hook(
    "execute.after",
    safe("tool.execute.after", (event) =>
      event?.status === "error" ? undefined : tracker.toolDone(event?.tool, event?.sessionID, event?.input),
    ),
  );

  const subscription = new AbortController();
  void (async () => {
    const events = context.event.subscribe({ types: Object.keys(V2_EVENTS), signal: subscription.signal });
    for await (const event of events) {
      const sessionID = event?.data?.sessionID;
      const kind = V2_EVENTS[event?.type];
      if (!sessionID || !kind) continue;
      // Not awaited: a parent lookup must not hold up the events that follow.
      void tracker.sessionEvent(kind, sessionID).catch((error) => log("warn", `event handling failed: ${error?.message}`));
    }
  })().catch((error) => {
    if (!subscription.signal.aborted) log("warn", `event subscription ended: ${error?.message ?? error}`);
  });
  return () => subscription.abort();
};

export default { id: "skillvolution", server, setup };
