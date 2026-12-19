---
name: soakue-lookup
description: Look up Toaq words, definitions and dictionary data (Toadua entries, Toakao tags, soakue metadata). Use whenever the user asks what a Toaq word means (even a quick one-word question like "what does toa mean?"), how to say something in Toaq, which Toaq words exist for a concept, who coined a word, or a word's frame, slots, arity, pronoun class or tags, or mentions Toadua, soakue, Toakao or "the Toaq dictionary" — even if you think you already know the word. Your own memory of Toaq vocabulary is unreliable and the dictionary changes constantly, so check this before answering any Toaq vocabulary question. Read-only: it can search the dictionary but never edit it.
---

# soakue-lookup

Searches a daily snapshot of the Toaq dictionary. Read-only.

## Running a lookup

Run `bash scripts/lookup.sh '<query>'`, using the path of this skill's folder. The first call downloads the repo (a few seconds); later calls in the same conversation reuse it.

- Pass the query as arguments, never on stdin (stdin is ignored, and an empty query silently returns arbitrary entries).
- Wrap the query in single quotes. `$`, `!`, `#`, `(` and `|` are special to the shell, and inside double quotes `$en` silently vanishes.
- Run `bash lookup.sh --help` once per conversation. It lists every operator and is the source of truth for syntax.
- Each call costs a step, so batch: combine several words into one query with `|` and raise `--limit`.
- Output is capped at 15 results by default. If it is cut, a footer says how many matched; narrow the query before raising the limit.
- Add `--notes` only when notes matter (usage comments, disagreements about a word). It is noisy.

## Query basics

- Bare words search head, body and notes: `cat`. Operators such as `=toa`, `@user`, `$en`, `/2` are in `--help`.
- Space means AND, `|` means OR, `!` negates, parentheses group.
- `order:` and `count:` must be at the top level. `(cat | dog) order:new` works; `cat | dog order:new` is an error.
- Add `!w:` by default to hide flagged entries. If the word you want doesn't turn up, retry without it, but beware the possible negative effects.

## Reading results

Each result is a header line followed by the definition:

`head [(frame) (dist) pron subj] @user date #id $scope score %tags`

- The bracketed metadata only appears for fully annotated entries. `frame` is the serial frame (https://toaq.me/Frame); `dist` says which slots are distributive (`d`) or not (`n`); `pron` is the animacy pronoun the subject binds (hó máq hóq tá ráı); the last item is the subject type (sA agent, sI individual, sE event, sP proposition, sS spatial = sE + sA + sI, sF free = anything).
- Next line: `[type]…: [gloss]‘…’; definition`. `▯` marks an argument slot. With `--notes`, notes are indented underneath.
- `score` is the net community vote. No author is authoritative, `@official` included: people often write better versions of official words, and nobody needs to stick to official vocabulary. Weigh score, date and notes instead.
- Toadua is community-edited, so entries are proposals, not rulings. Several entries for one head are normal (different senses, competing versions, and different definition languages; `$scope` is the definition's language). When entries disagree, show the main candidates with their scores and any relevant notes, and don't favor an entry just for being `@official`.
- Toadua has been slightly broken since February 2026, where every once in a while it will re-fetch the official (`@official` or `@examples` or `@countries`) words from its sources for those and create new entries for them. Don't trust the dates on these.
- A leading `⚠` means the entry is flagged, unless it is marked "textspeak" in its definition or a note. Flags:
  - invalid phonotactics or syllables
  - letters that aren't Toaq letters
  - deprecated official words (author starts with "old")
  - multi-syllable words with the glottal tone (◌̈)
  - clauses of the definition with conflicting slot counts
  - heads containing the deprecated roots "puoq" or "cıoı"

## Rules

- The data is a daily snapshot. A very new or just-edited entry may be missing.
- If nothing matches, say so and try a looser query (drop operators, use `~` instead of `=`). Never invent a definition.
- If the script fails (usually a download problem from the sandbox network), tell the user plainly. Don't answer from memory as though it were verified; if you offer a guess, label it unverified.
- Never try to change Toadua. This skill only searches.
