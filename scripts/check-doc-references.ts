#!/usr/bin/env bun
/**
 * Fails when a tracked Markdown file points at something that does not exist:
 * a relative link target, a backticked repo path, a `just <recipe>`, or a
 * `bun run <script>` from the package.json in the doc's own directory, or
 * app/package.json when there is none. Run from anywhere inside the repo.
 *
 * Every rule prefers skipping a token over reporting a false positive.
 */
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { posix } from "node:path";

export type ReferenceKind = "link" | "path" | "just" | "bun-run";

export type Reference = {
  kind: ReferenceKind;
  line: number;
  /** The text as written in the doc, used in the failure message. */
  text: string;
  /** Link or path target, recipe name, or script name. */
  target: string;
};

export type Repo = {
  /** Tracked files, as repo-relative POSIX paths. */
  files: ReadonlySet<string>;
  /** Every directory that contains a tracked file, repo-relative, without a trailing slash. */
  directories: ReadonlySet<string>;
  recipes: ReadonlySet<string>;
  /** Script names of each tracked package.json, keyed by its repo-relative path. */
  packageScripts: ReadonlyMap<string, ReadonlySet<string>>;
  /** True when git ignores the path, so it names build output rather than a source file. */
  isIgnored: (path: string) => boolean;
};

export type Failure = {
  file: string;
  line: number;
  reference: Reference;
  /** The package.json the doc's `bun run` scripts resolve against. */
  packageJson: string;
};

export const FIX_INSTRUCTION =
  "fix the reference, or delete the sentence if the thing it described is gone";

export function createRepo(
  trackedFiles: readonly string[],
  recipes: Iterable<string>,
  packageScripts: Readonly<Record<string, Iterable<string>>>,
  isIgnored: (path: string) => boolean = () => false,
): Repo {
  const directories = new Set<string>();
  for (const file of trackedFiles) {
    let dir = posix.dirname(file);
    while (dir !== "." && !directories.has(dir)) {
      directories.add(dir);
      dir = posix.dirname(dir);
    }
  }
  return {
    files: new Set(trackedFiles),
    directories,
    recipes: new Set(recipes),
    packageScripts: new Map(
      Object.entries(packageScripts).map(([path, scripts]) => [path, new Set(scripts)]),
    ),
    isIgnored,
  };
}

/** Top-level tracked directories and top-level tracked file names. */
function topLevelNames(repo: Repo): Set<string> {
  const names = new Set<string>();
  for (const file of repo.files) names.add(file.split("/")[0]);
  return names;
}

export function pathExists(repo: Repo, path: string): boolean {
  const normalized = posix.normalize(path).replace(/\/+$/, "");
  if (normalized === "." || normalized === "") return true;
  if (normalized.startsWith("../")) return false;
  return repo.files.has(normalized) || repo.directories.has(normalized);
}

/** Removes `#anchor`, `?query` and `:line` or `:line:col` or `:start-end` suffixes. */
export function stripLocation(target: string): string {
  return target
    .replace(/[#?].*$/, "")
    .replace(/:\d+(?::\d+)?(?:-\d+)?$/, "");
}

const FENCE = /^\s{0,3}(`{3,}|~{3,})/;
const INLINE_CODE = /(`+)(?!`)(.+?)(?<!`)\1(?!`)/g;
const INLINE_LINK = /!?\[(?:[^\]\\]|\\.)*\]\(\s*(<[^>]*>|[^\s()]*(?:\([^\s()]*\)[^\s()]*)*)(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)/g;
const REFERENCE_DEFINITION = /^\s{0,3}\[[^\]]+\]:\s*(<[^>]*>|\S+)/;

/** Pulls every checkable reference out of one Markdown document. */
export function extractReferences(markdown: string): Reference[] {
  const references: Reference[] = [];
  let fence: string | null = null;

  markdown.split("\n").forEach((rawLine, index) => {
    const line = index + 1;
    const fenceMatch = rawLine.match(FENCE);
    if (fence !== null) {
      if (fenceMatch && fenceMatch[1][0] === fence[0] && fenceMatch[1].length >= fence.length) {
        fence = null;
      } else {
        for (const ref of commandReferences(rawLine, line)) references.push(ref);
      }
      return;
    }
    if (fenceMatch) {
      fence = fenceMatch[1];
      return;
    }

    const codeSpans: string[] = [];
    const prose = rawLine.replace(INLINE_CODE, (_match, _ticks, code: string) => {
      codeSpans.push(code.trim());
      return " ";
    });

    for (const match of prose.matchAll(INLINE_LINK)) {
      references.push(...linkReference(match[1], line));
    }
    const definition = prose.match(REFERENCE_DEFINITION);
    if (definition) references.push(...linkReference(definition[1], line));

    for (const code of codeSpans) {
      references.push(...commandReferences(code, line));
      for (const word of code.split(/\s+/)) {
        if (word !== "") references.push({ kind: "path", line, text: word, target: word });
      }
    }
  });

  return references;
}

function linkReference(rawTarget: string, line: number): Reference[] {
  let target = rawTarget.startsWith("<") ? rawTarget.slice(1, -1) : rawTarget;
  if (target === "" || target.startsWith("#")) return [];
  if (/^[a-z][a-z0-9+.-]*:/i.test(target)) return []; // http:, https:, mailto: and other schemes
  if (target.startsWith("//")) return [];
  try {
    target = decodeURIComponent(target);
  } catch {
    return [];
  }
  return [{ kind: "link", line, text: rawTarget, target }];
}

/**
 * Commands start a line or follow a shell separator, after an optional `$ ` prompt,
 * VAR=value assignments and a `mise exec --` wrapper.
 */
const COMMAND_START =
  /(?:^|&&|\|\||[;|(])\s*(?:\$\s+)?(?:[A-Z_][A-Z0-9_]*=\S*\s+)*(?:mise\s+(?:exec|x)\s+--\s+)?/g;
const JUST = /^just((?:\s+-\S*)*)\s+([A-Za-z_][A-Za-z0-9_-]*)(?=\s|$|[;&|)])/;
const BUN_RUN = /^bun\s+run((?:\s+-\S*)*)\s+([A-Za-z_][A-Za-z0-9_:.-]*)(?=\s|$|[;&|)])/;

function commandReferences(code: string, line: number): Reference[] {
  const references: Reference[] = [];
  for (const start of code.matchAll(COMMAND_START)) {
    const rest = code.slice(start.index + start[0].length);
    const just = rest.match(JUST);
    if (just && !hasValueFlag(just[1])) {
      references.push({ kind: "just", line, text: just[0], target: just[2] });
    }
    const bunRun = rest.match(BUN_RUN);
    if (bunRun && !hasValueFlag(bunRun[1]) && !looksLikeFile(bunRun[2])) {
      references.push({ kind: "bun-run", line, text: bunRun[0], target: bunRun[2] });
    }
  }
  return references;
}

/** A flag such as `-f FILE` or `--cwd DIR` would make the next word its value, not a recipe. */
function hasValueFlag(flags: string): boolean {
  return flags.trim().split(/\s+/).some((flag) => flag !== "" && flag !== "--" && !flag.includes("="));
}

function looksLikeFile(script: string): boolean {
  return /\.(?:[cm]?[jt]sx?)$/.test(script);
}

/** Returns the repo-relative candidate to check for a backticked word, or null to skip it. */
export function repoPathCandidate(word: string, repo: Repo): string | null {
  const token = word.replace(/[.,;)]+$/, "");
  if (token === "" || token.includes("://")) return null;
  if (/[*?[\]{}<>$~…|"'`=]/.test(token) || token.includes("...")) return null;
  if (token.startsWith("/") || token.startsWith("-")) return null;
  const path = stripLocation(token);
  const first = path.split("/")[0];
  if (!topLevelNames(repo).has(first)) return null;
  return path;
}

/**
 * Resolves a candidate from the repo root, falling back to the doc's own directory.
 * A path git ignores at either place is build output and counts as resolved.
 */
export function resolveRepoPath(repo: Repo, docFile: string, path: string): boolean {
  const docDir = posix.dirname(docFile);
  const places = docDir === "." ? [path] : [path, posix.join(docDir, path)];
  return places.some((place) => pathExists(repo, place) || repo.isIgnored(place));
}

/** Resolves a link relative to the doc, or from the repo root when it starts with `/`. */
export function resolveLink(repo: Repo, docFile: string, target: string): boolean {
  const path = stripLocation(target);
  if (path === "") return true;
  if (path.startsWith("/")) return pathExists(repo, path.slice(1));
  return pathExists(repo, posix.join(posix.dirname(docFile), path));
}

const DEFAULT_PACKAGE_JSON = "app/package.json";

/** The package.json in the doc's own directory when there is one, else app/package.json. */
export function packageJsonFor(repo: Repo, docFile: string): string {
  const own = posix.join(posix.dirname(docFile), "package.json");
  return repo.packageScripts.has(own) ? own : DEFAULT_PACKAGE_JSON;
}

export function checkDocument(repo: Repo, docFile: string, markdown: string): Failure[] {
  const packageJson = packageJsonFor(repo, docFile);
  const failures: Failure[] = [];
  for (const reference of extractReferences(markdown)) {
    if (!isBroken(repo, docFile, packageJson, reference)) continue;
    failures.push({ file: docFile, line: reference.line, reference, packageJson });
  }
  return failures;
}

function isBroken(repo: Repo, docFile: string, packageJson: string, reference: Reference): boolean {
  switch (reference.kind) {
    case "link":
      return !resolveLink(repo, docFile, reference.target);
    case "path": {
      const candidate = repoPathCandidate(reference.target, repo);
      return candidate !== null && !resolveRepoPath(repo, docFile, candidate);
    }
    case "just":
      return !repo.recipes.has(reference.target);
    case "bun-run":
      return !repo.packageScripts.get(packageJson)?.has(reference.target);
  }
}

export function formatFailure(failure: Failure): string {
  const { reference } = failure;
  const what = {
    link: "link target does not exist",
    path: "path does not exist",
    just: `\`just ${reference.target}\` is not a recipe in justfile`,
    "bun-run": `\`bun run ${reference.target}\` is not a script in ${failure.packageJson}`,
  }[reference.kind];
  return `${failure.file}:${failure.line}: ${what}: ${reference.text}\n  -> ${FIX_INSTRUCTION}`;
}

function run(command: string, args: string[], cwd: string): string {
  const result = spawnSync(command, args, { cwd, encoding: "utf8" });
  if (result.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} failed: ${result.stderr || result.error}`);
  }
  return result.stdout;
}

function loadRepo(root: string): Repo {
  const tracked = run("git", ["ls-files", "-z"], root).split("\0").filter(Boolean);
  const recipes = run("just", ["--summary"], root).trim().split(/\s+/).filter(Boolean);
  const packageScripts = Object.fromEntries(
    tracked
      .filter((file) => posix.basename(file) === "package.json")
      .map((file) => {
        const packageJson = JSON.parse(readFileSync(`${root}/${file}`, "utf8")) as {
          scripts?: Record<string, string>;
        };
        return [file, Object.keys(packageJson.scripts ?? {})];
      }),
  );
  const isIgnored = (path: string) =>
    spawnSync("git", ["check-ignore", "--quiet", "--no-index", "--", path], { cwd: root }).status === 0;
  return createRepo(tracked, recipes, packageScripts, isIgnored);
}

function main(): number {
  const root = run("git", ["rev-parse", "--show-toplevel"], process.cwd()).trim();
  const repo = loadRepo(root);
  const docs = [...repo.files].filter((file) => file.endsWith(".md")).sort();
  const failures = docs.flatMap((doc) =>
    checkDocument(repo, doc, readFileSync(`${root}/${doc}`, "utf8")),
  );
  for (const failure of failures) console.error(formatFailure(failure));
  if (failures.length > 0) {
    console.error(`\n${failures.length} dead reference(s) in Markdown.`);
    return 1;
  }
  console.log(`Checked ${docs.length} Markdown files: no dead references.`);
  return 0;
}

if (import.meta.main) process.exit(main());
