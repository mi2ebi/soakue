#!/usr/bin/env node
import { readFile } from "node:fs/promises";
import { createSearch } from "./search.js";

const DEFAULT_LIMIT = 15;

function parseArgs(argv) {
    const options = {
        help: false,
        notes: false,
        limit: DEFAULT_LIMIT,
        query: [],
    };
    for (let i = 0; i < argv.length; i++) {
        const arg = argv[i];
        if (arg === "--") {
            options.query.push(...argv.slice(i + 1));
            break;
        }
        if (arg === "--help" || arg === "-h") {
            options.help = true;
        } else if (arg === "--notes") {
            options.notes = true;
        } else if (arg === "--limit") {
            const value = argv[++i];
            if (value === undefined || value.startsWith("--"))
                throw new Error("--limit needs a non-negative integer");
            options.limit = parseLimit(value);
        } else if (arg.startsWith("--limit=")) {
            options.limit = parseLimit(arg.slice("--limit=".length));
        } else if (arg.startsWith("--")) {
            throw new Error(`unknown option: ${arg}`);
        } else {
            options.query.push(arg);
        }
    }
    options.query = options.query.join(" ");
    return options;
}

function parseLimit(value) {
    if (!/^\d+$/.test(value))
        throw new Error(`invalid limit ${JSON.stringify(value)}; expected a non-negative integer`);
    const limit = Number(value);
    if (!Number.isSafeInteger(limit))
        throw new Error(`limit is too large: ${value}`);
    return limit;
}

function hasCountModifier(query) {
    let started = false;
    let quoted = false;
    for (let i = 0; i < query.length; i++) {
        const c = query[i];
        const atStart = !started && !quoted;
        if (c === '"') {
            started = true;
            quoted = !quoted;
        } else if (quoted) {
            continue;
        } else if (c === " ") {
            started = false;
        } else if (atStart && (c === "(" || c === "!" || c === "|")) {
            // these tokens don't start a term
        } else if (atStart && query.startsWith("count:", i)) {
            return true;
        } else {
            started = true;
        }
    }
    return false;
}

function showHelp(bare, operators) {
    console.log(`usage: node cli.js [options] [query ...]

search the Toaq dictionary.

options:
  --help, -h   show this help
  --notes      include entry notes in the results
  --limit N    default result limit (default: ${DEFAULT_LIMIT}); ignored when
               the query contains its own \`count:\` modifier

query syntax:
  separate terms are combined with AND. Use | for OR, ! for NOT,
  parentheses for grouping, and double quotes for phrases.

operators:`);
    let ops = [bare, ...operators];
    for (const operator of ops) {
        console.log(`  ${operator.tokens.join(", ").padEnd(15)} ${operator.desc}`);
    }
}

function hasAllMetadata(entry) {
    if (entry.type == null || entry.gloss == null) return false;
    const nonpredicate = entry.type !== "predicate"
        && ((entry.head ?? "").endsWith("-") || !(entry.body ?? "").includes("▯"));
    const predicate = [
        entry.frame,
        entry.distribution,
        entry.pronoun,
        entry.subject,
    ].every((value) => value != null);
    return nonpredicate || predicate;
}

function formatEntry(entry, includeNotes) {
    const metadata = hasAllMetadata(entry)
        ? [
            entry.frame == null ? null : `(${entry.frame})`,
            entry.distribution == null ? null : `(${entry.distribution})`,
            entry.pronoun,
            entry.subject,
        ].filter((value) => value != null).join(" ")
        : "";
    const score = entry.score === 0
        ? "±"
        : entry.score > 0 ? `+${entry.score}` : String(entry.score);
    const header = [
        `${entry.warn ? "⚠ " : ""}${entry.head ?? ""}${metadata ? ` [${metadata}]` : ""}`,
        `@${entry.user ?? ""}`,
        String(entry.date ?? "").slice(0, 10),
        `#${entry.id ?? ""}`,
        `$${entry.scope ?? ""}`,
        score,
    ].join(" ") + (entry.tags == null ? "" : ` %${entry.tags.replaceAll(" ", ",")}`);
    const definition =
        (entry.type == null ? "" : `[type]${entry.type}: `)
        + (entry.gloss == null ? "" : `[gloss]‘${entry.gloss}’; `)
        + (entry.body ?? "");
    const notes = includeNotes
        ? (entry.notes ?? []).map((note) =>
            `\n  ${note.user ?? ""} (${String(note.date ?? "").slice(0, 10)}): ${note.content ?? ""}`,
        ).join("")
        : "";
    return `${header}\n${definition}${notes}`;
}

function displayError(message) {
    console.error(
        message
            .replace(/<\/?code>/g, "`")
            .replace(/&amp;/g, "&")
            .replace(/&lt;/g, "<")
            .replace(/&gt;/g, ">"),
    );
}

async function main() {
    let options;
    try {
        options = parseArgs(process.argv.slice(2));
    } catch (error) {
        console.error(error.message);
        console.error('run "node cli.js --help" for usage');
        process.exitCode = 2;
        return;
    }
    const { bare, operators } = createSearch([]);
    if (options.help) {
        showHelp(bare, operators);
        return;
    }
    const dataURL = new URL("./data/toakue.json", import.meta.url);
    const dict = JSON.parse(await readFile(dataURL, "utf8"));
    if (!Array.isArray(dict))
        throw new Error("data/toakue.json must contain a json array");
    const hasUserCount = hasCountModifier(options.query);
    const results = createSearch(dict).search(options.query);

    if (results?.err) {
        displayError(results.err);
        process.exitCode = 1;
        return;
    }

    const displayedResults = hasUserCount
        ? results
        : results.slice(0, options.limit);

    if (!results.length) {
        console.log("No matches.");
        return;
    }

    if (displayedResults.length < results.length) {
        console.log(
            `Showing ${displayedResults.length} of ${results.length} matches.\n`,
        );
    }

    console.log(
        displayedResults
            .map(([entry]) => formatEntry(entry, options.notes))
            .join("\n\n"),
    );
}

main().catch((error) => {
    console.error(`cli.js: ${error.message}`);
    process.exitCode = 1;
});
