---
name: soakue-lookup
description: Look up Toaq words, definitions and dictionary data (Toadua entries, Toakao tags, soakue metadata). Use whenever the user asks what a Toaq word means (even a quick one-word question like "what does toa mean?"), how to say something in Toaq, which Toaq words exist for a concept, who coined a word, or a word's frame, slots, arity, pronoun class or tags; or if the user mentions Toadua, soakue, Toakao or "the Toaq dictionary". Use this skill even if you think you already know the word. Your own memory of Toaq vocabulary is unreliable and the dictionary changes constantly, so check this before answering any Toaq vocabulary question. Read-only: it can search the dictionary but never edit it. Does not teach Toaq grammar and cannot be used to write or translate sentences.
---

# soakue-lookup

Searches a daily snapshot of the Toaq dictionary. Read-only.

## Running a lookup

Run `bash scripts/lookup.sh '<query>'`, using the path of this skill's folder. The first call downloads the repo (a few seconds); later calls in the same conversation reuse it.

- Pass the query as arguments, never on stdin (stdin is ignored, and an empty query silently returns arbitrary entries).
- Wrap the query in single quotes. `$`, `!`, `#`, `(` and `|` are special to the shell, and inside double quotes `$en` silently vanishes.
- Run `bash scripts/lookup.sh --help` once per conversation. It lists every operator and is the source of truth for syntax.
- Each call costs a step, so batch: combine several words into one query with `|` and raise `--limit`.
- Output is capped at 15 results by default. If it is cut, a footer says how many matched; narrow the query before raising the limit.
- Add `--notes` only when notes matter (usage comments, disagreements about a word). It is noisy.
- The download is cached for the whole conversation, and the snapshot only changes when the user (soakue's maintainer) updates soakue. So the cache only matters if the user says they just added or edited entries: then run `rm -rf /tmp/soakue-lookup` and look again to fetch a fresh snapshot, before telling them a word is missing. Otherwise don't refresh; a new download wouldn't contain anything new.

## Query basics

- Bare words search head, body and notes: `cat`. Operators such as `=toa`, `@user`, `$en`, `/2` are in `--help`.
- Space means AND, `|` means OR, `!` negates, parentheses group.
- `order:` and `count:` must be at the top level. `(cat | dog) order:new` works; `cat | dog order:new` is an error.
- Add `!w:` by default to hide flagged entries. If the word you want doesn't turn up, retry without it, but beware the possible negative effects.
- `=` takes a regex, so a pattern that is not a possible Toaq word (see "Word shape" below) just matches nothing, silently. Before concluding a word doesn't exist, check that the spelling you typed is well-formed.
- `=` and `~` take regexes, so `~-$` finds prefixes (their heads end in `-`). Don't use negated character classes like `[^abc]` in them: the search code adds every possible tone after each vowel, and negated classes break that. For the same reason, tones are optional when searching; you never need to type them.

## Reading results

Each result is a header line followed by the definition:

`head [(frame) (dist) pron subj] @user date #id $scope score %tags`

- The bracketed metadata only appears for fully annotated entries. `frame` is the serial frame (https://toaq.me/Frame); `dist` says which slots are distributive (`d`) or not (`n`); `pron` is the animacy pronoun the subject binds (`hó` `máq` `hóq` `tá` `ráı`); the last item is the subject type (`sA` agent, `sI` individual, `sE` event, `sP` proposition, `sS` spatial = sE + sA + sI, `sF` free = anything).
- Next line: `[type]…: [gloss]‘…’; definition`. `▯` marks an argument slot. With `--notes`, notes are indented underneath.
- `score` is the net community vote. No author is authoritative, `@official` included: people often write better versions of official words, and nobody needs to stick to official vocabulary. Weigh score, date and notes instead. A score of `±` (0) is normal: about 80% of entries have a score of 0, so it doesn't mean the word is disliked.
- Toadua is community-edited, so entries are proposals, not rulings. Several entries for one head are normal (different senses, competing versions, and different definition languages; `$scope` is the definition's language). When entries disagree, show the main candidates with their scores and any relevant notes, and don't favor an entry just for being `@official`.
- Toadua has been slightly broken since February 2026, where every once in a while it will re-fetch the official (`@official` or `@examples` or `@countries`) words from its sources for those and create new entries for them. Don't trust the dates on these.
- Old Toaq: `y` used to be a vowel and `ou` used to be a diphthong, and both were removed; there used to be 7 tones and now there are 4. Don't automatically trust notes written before December 2022 that contain Toaq words.
- A leading `⚠` means the entry is flagged, unless it is marked "textspeak" in its definition or a note. Flags:
  - invalid phonotactics or syllables
  - letters that aren't Toaq letters
  - deprecated official words (author starts with "old")
  - multi-syllable words with the glottal tone (`◌̈`)
  - clauses of the definition with conflicting slot counts
  - heads containing the deprecated roots `puoq` or `cıoı`

## Word shape (raku)

This is only so you can sanity-check a spelling (a query, or a word you are about to suggest as a proposal). The flags above are computed from these same rules, so the `⚠` on an existing entry is the authority; the rules below are a summary of them.

A word is a sequence of *raku* (syllables). One raku is:

- **Onset:** one of `m p b f n t d c z ꝡ s r l j k g h '`, or one of the digraphs `nh ch sh`. A raku may have no onset only at the very start of a word. Anywhere else, a raku that starts with a vowel is written with an apostrophe: `leq'aka`, not `leqaka`. At the start of a word that glottal stop is not written (so the word `aka` is the word-initial form of `'aka`).
- **Glide (optional):** one extra vowel between the onset and the nucleus, as in `mıe`, `lua`. Any of `a e ı o u` can be a glide. The sequences `nhı`, `ꝡı` and `ꝡu` are not allowed, and that applies whether or not a glide follows: `nhıa`, `nhı` and `nhıq` are all equally invalid.
- **Nucleus:** a single vowel (`a e ı o u`) that may take a coda `q` or `m`; or a diphthong `aı eı oı ao`, which takes no coda.
- **Coda:** only `q` or `m`, only after a single vowel nucleus (i.e. `beq` and `beaq` are valid, but not `beaıq`). `q` never starts a raku; it can only be a coda. Words never end a raku in any other consonant.

**Letters:** the Toaq i is the dotless `ı`; `ꝡ` is a single letter, pronounced `[w]` after `e`/`i`, `[j]` after `o`/`u`, and in free variation `[j~w]` after `a`, `q` or `m` (the only other places it can appear). `[v]` is not a Toaq phoneme or letter, which is why people are free to type `v` for `ꝡ`. In queries you can type `i` for `ı`, `v`/`w`/`y` for `ꝡ` and `x` for `'` (the search normalizes them), but heads you propose should use the real letters. Also rejected anywhere in a word: `ae`, `au`, `ou`, `aıq`, `aoq`, `eıq`, `oıq`, `nhı`, `ꝡı`, `ꝡu`.

**Spelling is exact:** `tama`, `tam'a` and `tamma` are three different words, so the apostrophe and a doubled `m` both matter. Never try to "fix" or normalize them.

Diacritics (acute, circumflex, diaeresis, underdot) are ignored for checking whether a word is well-formed.

**Tone** is mostly grammatical, not lexical. Some usual defaults by part of speech (not an exhaustive list): falling for predicates (predicate heads in the dictionary are written with no tone mark); rising for determiners, pronouns, focus markers and similar (e.g. `hú`, `máo`); glottal (`◌̈`) for subclause openers and other odd grammar words; hiatus (written `◌̂`) for adjunct heads (the things that turn something into an adverb or preposition). Don't pick or explain tones beyond that.

**Prefixes** (heads that end in `-`, e.g. `chu-`, `cıa-`, `su-`) occupy their own lexical space and are always productive: any prefix can attach to any compatible word, so don't expect "prefix + word" results to have their own entry. When prefixes are attached to a word, the last prefix on the word is marked with an underdot: `chu-` + `nheoı` is written `chụnheoı`, not `chunheoı`, and `cıa-` + `cesalaq` is `cıạcesalaq`. Search prefixes with `~-$` or `type:prefix`.

**Proposing new words.** Coinages in Toaq are not limited to compounds. When suggesting words, explore different derivational strategies. Look up relevant existing words and use only verified Toaq roots when constructing native derivations. Check every proposed form against the raku rules and search for existing entries before presenting it. Possible approaches include:

- **Borrowing:** Adapt words from natural languages, constructed languages, historical languages, or reconstructed proto-languages; this can be phonological, orthographic, or partial.
- **Calquing:** Translate a foreign word's components, internal structure, metaphor, or semantic development rather than borrowing its sounds.
- **Phono-semantic matching (PSM):** Approximate the sound of a foreign word or expression while incorporating native morphemes that provide a related meaning. This can produce a word that simultaneously resembles its source phonetically and has an internally meaningful Toaq component.
- **Compounding:** Combine existing Toaq roots.
- **Blending:** Merge portions of multiple words.
- **Clipping and contraction:** Shorten existing words or compress phrases into single words.
- **Back-formation:** Create a new form by reinterpreting an existing word's structure.
- **Reduplication:** Repeat all or part of a word.
- **Reanalysis:** Give an existing or borrowed sequence a new morphological segmentation.
- **Analogy:** Model a word on an existing word or derivational pattern.
- **Reversal and other transformations:** Reverse, rearrange, or otherwise play with existing forms.
- **A priori invention:** Choose an entirely new form based on its aesthetic or phonological qualities; word generators can help.
- **Sound symbolism and onomatopoeia:** Choose sounds that evoke a concept, sensation, movement, or real-world sound.
- **References and wordplay:** Use proper names, cultural references, acronyms, initialisms, puns, or even things like programming languages. Get creative with it!

## What this skill does not do

This skill gives you a dictionary and enough word-shape rules to check spelling. It deliberately does not teach Toaq grammar, and your own knowledge of Toaq grammar is not reliable enough to fill the gap. So:

- Do not write, translate, parse, gloss or correct Toaq sentences or phrases. If asked, say plainly that you can't do that reliably, and offer what you can do instead: look up the words, show their frames and definitions, and suggest where to ask the community.
- Do not explain how particles, serial verb frames, illocutions, subordination etc. work from memory. You can quote what a dictionary entry or note says.
- Frame/dist/pron/subj metadata are things to report, not rules to apply to build clauses. The user will know how to interpret them (and likely how to apply them to new words you propose).

## Rules

- The data is a daily snapshot. A very new or just-edited entry may be missing (see the cache note above).
- If nothing matches, say so and try a looser query (drop operators, use `~` instead of `=`). Never invent a definition.
- If the script fails (usually a download problem from the sandbox network), tell the user plainly. Don't answer from memory as though it were verified; if you offer a guess, label it unverified.
- Never try to change the actual data source (Toadua). This skill only searches.
