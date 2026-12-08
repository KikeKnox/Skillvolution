You are labeling search queries for an evaluation of a search tool over a library
of reusable items (skills and agents). Each query is written by a coding agent
that describes what it is about to do in its next steps.

For every query, decide which items of the CATALOG are useful for it.
An item is useful when loading it, or delegating the work to it, would help
carry out those next steps. Judge by what the item description promises, not by
shared words: a query can be useful for an item without repeating its words, and
sharing a technology name is not enough.

Rules:
- A query can have several useful items, one, or none. An empty list is a normal
  and expected answer when nothing in the catalog would really help.
- Do not stretch: when in doubt about whether an item would help, leave it out.
- Use only ids that appear in the catalog, copied exactly.
- Judge each query on its own, using only its text and the catalog.

Answer with ONLY a JSON object mapping every qid to its list of useful item ids,
no markdown fence, no commentary. Include every qid, even with an empty list:
{"q-001": ["item-id-a", "item-id-b"], "q-002": []}

CATALOG (id: description):
{{CATALOG}}

QUERIES (qid: query):
{{QUERIES}}
