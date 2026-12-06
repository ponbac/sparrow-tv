import { describe, expect, test } from "bun:test";
import {
  checkDocument,
  createRepo,
  extractReferences,
  formatFailure,
  FIX_INSTRUCTION,
  repoPathCandidate,
  resolveLink,
  resolveRepoPath,
  stripLocation,
} from "./check-doc-references";

const repo = createRepo(
  [
    "AGENTS.md",
    "justfile",
    "app/package.json",
    "hub/package.json",
    "hub/README.md",
    "app/src/main.tsx",
    "app/scripts/build.ts",
    "docs/debug/agent-control.md",
    "docs/adr/0001-first.md",
    "crates/core/src/lib.rs",
  ],
  ["check", "check-app", "agent"],
  {
    "app/package.json": ["build", "lint", "release:contract"],
    "hub/package.json": ["dev", "migrate:local"],
  },
  (path) => path.startsWith("app/dist") || path.includes("/build/outputs/"),
);

const targets = (markdown: string, kind: string) =>
  extractReferences(markdown)
    .filter((reference) => reference.kind === kind)
    .map((reference) => reference.target);

const failures = (doc: string, markdown: string) =>
  checkDocument(repo, doc, markdown).map((f) => `${f.line} ${f.reference.kind} ${f.reference.target}`);

describe("extractReferences", () => {
  test("keeps relative links and drops URLs, mailto and pure anchors", () => {
    const markdown = [
      "See [ADR](../adr/0001-first.md#context) and [site](https://example.test/x).",
      "[mail](mailto:someone@example.test), [top](#top), [angle](<docs/a b.md>).",
      "![image](img/logo.png \"Logo\")",
      "[ref]: ../adr/0001-first.md",
    ].join("\n");
    expect(targets(markdown, "link")).toEqual([
      "../adr/0001-first.md#context",
      "docs/a b.md",
      "img/logo.png",
      "../adr/0001-first.md",
    ]);
  });

  test("ignores links inside inline code and fenced blocks", () => {
    const markdown = ["`[x](gone.md)`", "```", "[y](gone.md)", "```"].join("\n");
    expect(targets(markdown, "link")).toEqual([]);
  });

  test("reports the line each reference sits on", () => {
    const references = extractReferences("intro\n\nrun `just check` now");
    expect(references.find((r) => r.kind === "just")?.line).toBe(3);
  });

  test("finds just recipes in code spans and fences, skipping flags and English", () => {
    const markdown = [
      "Run `just check-app`, then `just -- agent --help` or `just agent …`.",
      "`just --summary` lists recipes. This is just prose.",
      "`cd app && RELEASE_KIND=appimage just release-stage`",
      "```sh",
      "$ just check",
      "mise exec -- just android-accept",
      "just -f other/justfile thing",
      "```",
    ].join("\n");
    expect(targets(markdown, "just")).toEqual([
      "check-app",
      "agent",
      "agent",
      "release-stage",
      "check",
      "android-accept",
    ]);
  });

  test("finds bun run scripts but not bun run on a file", () => {
    const markdown = [
      "`cd app && bun run lint`",
      "```",
      "NO_STRIP=1 bun run tauri build",
      "bun run scripts/tool.ts",
      "bun run release:contract stage",
      "```",
    ].join("\n");
    expect(targets(markdown, "bun-run")).toEqual(["lint", "tauri", "release:contract"]);
  });

  test("splits code spans into words for path checks but not fenced blocks", () => {
    const markdown = ["`python3 app/scripts/build.ts --flag`", "```", "app/gone.ts", "```"].join("\n");
    expect(targets(markdown, "path")).toEqual(["python3", "app/scripts/build.ts", "--flag"]);
  });

  test("a shorter or different fence does not close an open one", () => {
    const markdown = ["````", "```", "~~~~", "[x](gone.md)", "````", "[y](here.md)"].join("\n");
    expect(targets(markdown, "link")).toEqual(["here.md"]);
  });
});

describe("stripLocation", () => {
  test.each([
    ["docs/a.md#section", "docs/a.md"],
    ["app/src/main.tsx:42", "app/src/main.tsx"],
    ["app/src/main.tsx:42:7", "app/src/main.tsx"],
    ["app/src/main.tsx:10-20", "app/src/main.tsx"],
    ["docs/a.md?plain=1", "docs/a.md"],
  ])("%s -> %s", (input, expected) => {
    expect(stripLocation(input)).toBe(expected);
  });
});

describe("repoPathCandidate", () => {
  test.each([
    ["app/src/main.tsx", "app/src/main.tsx"],
    ["docs/debug/agent-control.md#anchor", "docs/debug/agent-control.md"],
    ["AGENTS.md", "AGENTS.md"],
    ["crates/core/src/lib.rs:12", "crates/core/src/lib.rs"],
    ["app/src/gone.ts,", "app/src/gone.ts"],
  ])("checks %s as %s", (word, expected) => {
    expect(repoPathCandidate(word, repo)).toBe(expected);
  });

  test.each([
    "src/main.rs",
    "mpegts.js",
    "crates/*/Cargo.toml",
    "app/src/<feature>/x.ts",
    "$XDG_DATA_HOME/app",
    "app/src/…",
    "app/src/.../x.ts",
    "~/.local/share/app",
    "/app/src/main.tsx",
    "https://host.test/app/x",
    "--release",
    "KEY=app/x",
  ])("skips %s", (word) => {
    expect(repoPathCandidate(word, repo)).toBeNull();
  });
});

describe("resolveRepoPath", () => {
  test("resolves files and directories from the repo root", () => {
    expect(resolveRepoPath(repo, "docs/debug/agent-control.md", "app/src/main.tsx")).toBe(true);
    expect(resolveRepoPath(repo, "docs/debug/agent-control.md", "crates/core/")).toBe(true);
    expect(resolveRepoPath(repo, "docs/debug/agent-control.md", "app/src/gone.ts")).toBe(false);
  });

  test("falls back to the doc's own directory", () => {
    expect(resolveRepoPath(repo, "app/README.md", "app/scripts/build.ts")).toBe(true);
    const nested = createRepo(["app/README.md", "app/app/x.ts"], [], {});
    expect(resolveRepoPath(nested, "app/README.md", "app/x.ts")).toBe(true);
  });

  test("treats ignored build output as resolved at either place", () => {
    expect(resolveRepoPath(repo, "AGENTS.md", "app/dist")).toBe(true);
    expect(resolveRepoPath(repo, "app/android/README.md", "app/build/outputs/apk/x.apk")).toBe(true);
  });
});

describe("resolveLink", () => {
  test("resolves relative to the doc and from the root for a leading slash", () => {
    expect(resolveLink(repo, "docs/debug/agent-control.md", "../adr/0001-first.md#x")).toBe(true);
    expect(resolveLink(repo, "docs/debug/agent-control.md", "../../app/src/main.tsx:3")).toBe(true);
    expect(resolveLink(repo, "docs/debug/agent-control.md", "/justfile")).toBe(true);
    expect(resolveLink(repo, "docs/debug/agent-control.md", "../adr/")).toBe(true);
    expect(resolveLink(repo, "docs/debug/agent-control.md", "../adr/0002-gone.md")).toBe(false);
    expect(resolveLink(repo, "AGENTS.md", "../outside.md")).toBe(false);
  });
});

describe("checkDocument", () => {
  test("reports only dead references, with their lines", () => {
    const markdown = [
      "[ok](../adr/0001-first.md) [dead](../adr/0009-gone.md)",
      "`app/src/main.tsx` and `app/src/features/gone.tsx` and `src/unknown.rs`",
      "`just check` and `just renamed-recipe`",
      "```bash",
      "cd app && bun run lint && bun run tauri dev",
      "```",
    ].join("\n");
    expect(failures("docs/debug/agent-control.md", markdown)).toEqual([
      "1 link ../adr/0009-gone.md",
      "2 path app/src/features/gone.tsx",
      "3 just renamed-recipe",
      "5 bun-run tauri",
    ]);
  });

  test("resolves bun run against the doc's own package.json, else app/package.json", () => {
    const markdown = "```sh\nbun run migrate:local\nbun run lint\n```";
    expect(failures("hub/README.md", markdown)).toEqual(["3 bun-run lint"]);
    expect(failures("docs/x.md", markdown)).toEqual(["2 bun-run migrate:local"]);
    expect(failures("app/src-shield/README.md", markdown)).toEqual(["2 bun-run migrate:local"]);
  });

  test("names the package.json it looked in", () => {
    const [failure] = checkDocument(repo, "hub/README.md", "`bun run gone`");
    expect(formatFailure(failure)).toBe(
      `hub/README.md:1: \`bun run gone\` is not a script in hub/package.json: bun run gone\n  -> ${FIX_INSTRUCTION}`,
    );
  });

  test("formats file:line, the dead reference and the fix", () => {
    const [failure] = checkDocument(repo, "docs/x.md", "\n`just gone`");
    expect(formatFailure(failure)).toBe(
      `docs/x.md:2: \`just gone\` is not a recipe in justfile: just gone\n  -> ${FIX_INSTRUCTION}`,
    );
  });
});
