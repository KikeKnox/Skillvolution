You are helping build a set of realistic requests that a coding agent sends to a
search tool over a library of reusable know-how documents. Below are the
descriptions of ALL documents in the library.

Write exactly {{COUNT}} search queries for tasks in which NONE of these documents
would help. A query says what the agent is about to do in its next steps, with
which technologies and with which tools. It is a single line of plain text, 8 to
30 words, with no quotes around it.

- About half of the queries must share domain vocabulary with some document
  (same technology, same kind of system) but ask for a different procedure than
  that document teaches, so the document would not actually help.
- The other half are unrelated everyday coding tasks (a different stack, a
  different kind of problem).
- Suggested area to lean on for this batch: {{AREA}}.
- Vary the language: "es" (Spanish), "en" (English), "mix" (Spanish with
  English technical terms), roughly a third each.
- Vary the form: "step" (one concrete next step), "steps" (a short list of
  steps in one line), "error" (an error message or symptom plus the intent).
- Never mention the library, its documents or that this is a test.

Answer with ONLY a JSON array of {{COUNT}} objects, no markdown fence, no commentary:
[{"query": "...", "lang": "es|en|mix", "form": "step|steps|error"}, ...]

DESCRIPTIONS:
{{DESCRIPTIONS}}
