You are helping build a set of realistic requests that a coding agent sends to a
search tool over a library of reusable know-how documents. Below is ONE document
(its description and the start of its body).

Write exactly 4 search queries, each written by a coding agent that is in a
situation where this document would help it. A query says what the agent is
about to do in its next steps, with which technologies and with which tools. It
is a single line of plain text, 8 to 30 words, with no quotes around it.

Vary the four queries:
- Language: use "es" (Spanish), "en" (English) and "mix" (Spanish with English
  technical terms) at least once each; the fourth is free.
- Form: "step" (one concrete next step), "steps" (a short list of steps in one
  line) and "error" (an error message or symptom plus what the agent intends
  to do about it) at least once each; the fourth is free.
- Abstraction: from very concrete (file names, crates, commands) to general
  (the kind of problem).

At least two of the four queries must NOT reuse the words of the description:
describe the situation in your own terms, as an agent that has not read the
document would. Never mention the document, its title, its id or that a document
exists. Do not invent project names.

Answer with ONLY a JSON array of 4 objects, no markdown fence, no commentary:
[{"query": "...", "lang": "es|en|mix", "form": "step|steps|error"}, ...]

DESCRIPTION:
{{DESCRIPTION}}

BODY (truncated):
{{BODY}}
