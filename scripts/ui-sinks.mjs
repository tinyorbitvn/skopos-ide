// The ways a page hands text to the browser as markup, as code or as an address to load.
// `ui-sinks.test.mjs` keeps `ui/src` free of them. A comment that spells one out is found
// too: word it differently.

const SINKS = [
  { name: "dangerouslySetInnerHTML", pattern: /\bdangerouslySetInnerHTML\b/g },
  // An assignment, not a read or a comparison.
  { name: "innerHTML", pattern: /\.innerHTML\s*\+?=(?!=)/g },
  { name: "outerHTML", pattern: /\.outerHTML\s*\+?=(?!=)/g },
  { name: "insertAdjacentHTML", pattern: /\binsertAdjacentHTML\b/g },
  { name: "document.write", pattern: /\bdocument\.write(?:ln)?\s*\(/g },
  { name: "window.open", pattern: /\bwindow\.open\s*\(/g },
  // The global function, not a method of that name.
  { name: "eval", pattern: /(?<![.\w$])eval\s*\(/g },
  { name: "new Function", pattern: /\bnew\s+Function\s*\(/g },
  // A link the webview follows itself. An arrow function's `=>` does not end the tag.
  { name: "a href", pattern: /<a\s(?:=>|[^>])*?\bhref\b/g },
  // Leaving the page. A hash route and a reload stay on it.
  { name: "location", pattern: /\blocation\.(?:href\s*=(?!=)|(?:assign|replace)\s*\()/g },
];

/**
 * The two calls of the web edition that leave the page, named by file and sink, never by line.
 * The web page has no native side to open a link, so it opens an outside link itself, in a new
 * tab, once `externalUrl` has checked the address; and it leaves for the server's own sign-in
 * address when the session is gone. Each file may hold its sink exactly once.
 */
export const ALLOWED = [
  { file: "ui/src/ipc/transport/web.ts", name: "window.open" },
  { file: "ui/src/platform/web.ts", name: "location" },
];

/**
 * What is wrong with the sinks of one file of `ui/src`, as lines of text. `file` is its path
 * from the repository root with `/` separators. A sink that is not allowed for that file is
 * `<file>:<line> <name>`; an allowed sink that is not there exactly once is one line of its own,
 * so a stale entry cannot stay and a second call cannot join the first.
 */
export function unexpectedSinks(file, text) {
  const allowed = ALLOWED.filter((entry) => entry.file === file).map((entry) => entry.name);
  const found = findSinks(text);
  const lines = found
    .filter((sink) => !allowed.includes(sink.name))
    .map((sink) => `${file}:${sink.line} ${sink.name}`);
  for (const name of allowed) {
    const count = found.filter((sink) => sink.name === name).length;
    if (count !== 1) lines.push(`${file} ${name} is allowed once, found ${count}`);
  }
  return lines;
}

/** Every sink in the text, in its order, as `{ line, name }` with lines counted from 1. */
export function findSinks(text) {
  const found = [];
  for (const { name, pattern } of SINKS) {
    for (const match of text.matchAll(pattern)) found.push({ at: match.index, name });
  }
  found.sort((a, b) => a.at - b.at);
  return found.map(({ at, name }) => ({ line: text.slice(0, at).split("\n").length, name }));
}
