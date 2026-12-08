import { describe, expect, test } from "bun:test";
import { createServer, type Socket } from "node:net";
import { mkdtemp, rm, access, chmod } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  agentErrorTags,
  agentPhases,
  parseAgentWireResponse,
} from "../../app/src/features/agent-control/agent-control-response";
import fixture from "../../app/src/features/agent-control/agent-control-snapshot.json";
import { APP_HINTS, CLI_HINTS, WAIT_TIMEOUT_HINT } from "./help";

const cli = resolve(import.meta.dir, "cli.ts");
const token = "synthetic-test-token-only";

describe("Agent Control CLI help", () => {
  test("documents every phase and error tag the protocol defines", async () => {
    const help = await run(["--help"]);
    expect(help.code).toBe(0);
    const documented = (tag: string) =>
      new RegExp(`^  ${tag}  `, "m").test(help.stdout);
    const tags = [...agentPhases, ...agentErrorTags, ...Object.keys(CLI_HINTS)];
    expect(tags.filter((tag) => !documented(tag))).toEqual([]);
    expect(help.stdout).toContain("just run-desktop");
  });

  test("CLI error tags never reuse an app error tag", () => {
    const app = new Set<string>(agentErrorTags);
    expect(Object.keys(CLI_HINTS).filter((tag) => app.has(tag))).toEqual([]);
  });
});

describe("Agent Control snapshot fixture", () => {
  test("the schema keeps every field the producer sends", () => {
    // The Rust socket test asserts its real snapshot equals this file.
    expect<unknown>(parseAgentWireResponse(fixture)).toEqual(fixture);
  });

  test("a snapshot from an app before Watched before still parses", () => {
    const older = structuredClone(fixture);
    delete (older.result.guide.rows as { watched?: number }).watched;
    expect<unknown>(parseAgentWireResponse(older)).toEqual(older);
  });

  test("the list of Follows' focus parses, and nothing that names a row", () => {
    // agent_control/tests.rs makes these same names from the Rust side.
    const parses = (focus: string) => {
      const snapshot = structuredClone(fixture);
      snapshot.result.guide.focus = focus;
      return parseAgentWireResponse(snapshot) !== null;
    };
    expect(["follows:row:3", "follows:close"].map(parses)).toEqual([true, true]);
    expect(
      ["follows:row:", "follows:row:x", "follows:Alpha FC", "follows:row:3:Alpha"].map(
        parses,
      ),
    ).toEqual([false, false, false, false]);
  });

  test("a snapshot from an app before Follows still parses", () => {
    const older: { result: { guide: { followed?: number; follows?: unknown } } } =
      structuredClone(fixture);
    delete older.result.guide.followed;
    delete older.result.guide.follows;
    expect<unknown>(parseAgentWireResponse(older)).toEqual(older);
  });
});

describe("Agent Control CLI failures name the fix", () => {
  test.each([
    [["frobnicate"], "usage"],
    [[], "usage"],
    [["ping", "extra"], "usage"],
    [["tune", "  "], "usage"],
    [["wait"], "invalid-wait"],
    [["wait", "--phase", "playing", "--timeout-ms", "0"], "invalid-wait"],
    [["wait", "--media-advancing", "--interval-ms", "10"], "invalid-wait"],
  ] as const)("%p is %s", async (args, tag) => {
    const result = await withSocket(() => undefined, [...args]);
    expectCliFailure(result, tag);
  });

  test.each(["SPARROW_AGENT_SOCKET", "SPARROW_AGENT_TOKEN"])(
    "missing %s is missing-environment",
    async (name) => {
      const result = await run(["ping"], {
        SPARROW_AGENT_SOCKET: "/tmp/sparrow-cli-no-such.sock",
        SPARROW_AGENT_TOKEN: token,
        [name]: undefined,
      });
      expectCliFailure(result, "missing-environment");
      expect(result.stderr).not.toContain(token);
    },
  );

  test("no socket file is no-listener", async () => {
    const directory = await mkdtemp(join(tmpdir(), "sparrow-cli-"));
    const path = join(directory, "agent.sock");
    try {
      const result = await run(["ping"], {
        SPARROW_AGENT_SOCKET: path,
        SPARROW_AGENT_TOKEN: token,
      });
      expectCliFailure(result, "no-listener");
      expect(result.stderr).not.toContain(path);
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  });

  // root can open any socket file, so the failure needs an ordinary user.
  test.skipIf(process.getuid?.() === 0)(
    "a socket this user cannot open is transport",
    async () => {
      const result = await withSocket(
        () => undefined,
        ["ping"],
        false,
        (path) => chmod(path, 0),
      );
      expectCliFailure(result, "transport");
    },
  );

  test.each([...agentErrorTags])("app error %s prints its hint", async (tag) => {
    const envelope = {
      ok: false,
      error:
        tag === "ambiguous-channel"
          ? { _tag: tag, names: ["A", "B"] }
          : { _tag: tag },
    };
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(envelope) + "\n"),
      ["tune", "Fixture"],
    );
    expect(result.code).toBe(2);
    expect(JSON.parse(result.stdout)).toEqual(envelope);
    expect(result.stderr).toBe(`hint: ${APP_HINTS[tag]}\n`);
  });

  test("a wait timeout prints the last response and its hint", async () => {
    const result = await withSocket(
      (socket) => socket.end(snapshot(100, 10)),
      [
        "wait",
        "--phase",
        "failed",
        "--timeout-ms",
        "150",
        "--interval-ms",
        "50",
      ],
    );
    expect(result.code).toBe(3);
    expect(JSON.parse(result.stdout).last.result._tag).toBe("snapshot");
    expect(result.stderr).toBe(`hint: ${WAIT_TIMEOUT_HINT}\n`);
  });
});

describe("Agent Control CLI real Unix sockets", () => {
  test.each(["", '{"ok":true'])(
    "rejects EOF without a framed response (%s)",
    async (body) => {
      const result = await withSocket((socket) => socket.end(body), ["ping"]);
      expectCliFailure(result, "closed");
    },
  );

  test.each([
    "null",
    '{"ok":true}',
    '{"ok":true,"result":{"_tag":"stopped"}}',
    '{"ok":false,"error":{"_tag":"secret-provider-url"}}',
  ])("rejects malformed or mismatched envelopes (%s)", async (body) => {
    const result = await withSocket(
      (socket) => socket.end(body + "\n"),
      ["ping"],
    );
    expectCliFailure(result, "invalid-response");
  });

  test("snapshots strip fields the producer does not send", async () => {
    const response = JSON.parse(snapshot(100, 10));
    response.result.diagnostics.extra = token;
    response.result.diagnostics.media.extra = token;
    response.result.guide.extra = token;
    response.result.guide.hub.extra = token;
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual(JSON.parse(snapshot(100, 10)));
    expect(result.stdout).not.toContain(token);
  });

  test("bounds unterminated responses", async () => {
    const result = await withSocket(
      (socket) => socket.write("x".repeat(300_000)),
      ["ping"],
    );
    expectCliFailure(result, "invalid-response");
  });

  test("validates split frames and strips arbitrary error fields", async () => {
    const result = await withSocket(
      (socket) => {
        socket.write('{"ok":false,');
        socket.end(
          JSON.stringify({
            error: { _tag: "unavailable", message: token },
          }).slice(1) + "\n",
        );
      },
      ["ping"],
    );
    expect(result.code).toBe(2);
    expect(JSON.parse(result.stdout)).toEqual({
      ok: false,
      error: { _tag: "unavailable" },
    });
    expect(result.stderr).toBe(`hint: ${APP_HINTS.unavailable}\n`);
  });

  test("wait's absolute deadline includes an unresponsive RPC", async () => {
    const start = performance.now();
    const result = await withSocket(
      () => undefined,
      ["wait", "--phase", "playing", "--timeout-ms", "150"],
    );
    expect(result.code).toBe(3);
    expect(performance.now() - start).toBeLessThan(1500);
  });

  test("incoming bytes cannot extend wait's absolute deadline", async () => {
    const start = performance.now();
    const result = await withSocket(
      (socket) => {
        const timer = setInterval(() => socket.write(" "), 10);
        socket.once("close", () => clearInterval(timer));
      },
      ["wait", "--phase", "playing", "--timeout-ms", "150"],
    );
    expect(result.code).toBe(3);
    expect(performance.now() - start).toBeLessThan(1500);
  });

  test("one repeated snapshot never proves motion", async () => {
    const result = await withSocket(
      (socket) => socket.end(snapshot(100, 10)),
      waitArgs,
    );
    expect(result.code).toBe(3);
  });

  test.each(["paused", "frames-only", "time-only"])(
    "rejects %s motion evidence",
    async (kind) => {
      let sample = 0;
      const result = await withSocket((socket) => {
        sample += 1;
        socket.end(
          snapshot(
            kind === "frames-only" ? 100 : sample * 100,
            kind === "time-only" ? 10 : sample * 10,
            kind === "paused" ? "paused" : "playing",
          ),
        );
      }, waitArgs);
      expect(result.code).toBe(3);
    },
  );

  test("requires time and frames growing across fresh playing snapshots", async () => {
    let sample = 0;
    const result = await withSocket((socket) => {
      sample += 1;
      socket.end(snapshot(sample * 100, sample * 10));
    }, waitArgs);
    expect(result.code).toBe(0);
    expect(sample).toBe(2);
  });

  test("snapshots carry how long ago the Hub last answered", async () => {
    const response = JSON.parse(snapshot(100, 10));
    response.result.guide.hub = {
      state: "ok",
      contactAgeSeconds: 180,
      sports: 2,
      sharing: true,
      sentAgeSeconds: 60,
      readAgeSeconds: 30,
    };
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout).result.guide.hub).toEqual({
      state: "ok",
      contactAgeSeconds: 180,
      sports: 2,
      sharing: true,
      sentAgeSeconds: 60,
      readAgeSeconds: 30,
    });
  });

  test("an app from before Follows sync still answers snapshot", async () => {
    const response = JSON.parse(snapshot(100, 10));
    const { follows: _sync, followsAgeSeconds: _age, followsCounts: _counts, ...hub } =
      response.result.guide.hub;
    const { waiting: _waiting, ...follows } = response.result.guide.follows;
    response.result.guide.hub = hub;
    response.result.guide.follows = follows;
    expect(hub).not.toHaveProperty("follows");
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual(response);
  });

  test("snapshots say how syncing Follows stands, in counts", async () => {
    const response = JSON.parse(snapshot(100, 10));
    response.result.guide.hub.follows = "over";
    response.result.guide.hub.followsAgeSeconds = 45;
    response.result.guide.hub.followsCounts = {
      over: 1,
      other: 2,
      unresolved: 0,
      unkept: 3,
      unreadable: 0,
      unrepresentable: 0,
    };
    response.result.guide.follows.waiting = 2;
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual(response);
  });

  test("a sync word this CLI does not know is refused", async () => {
    const response = JSON.parse(snapshot(100, 10));
    response.result.guide.hub.follows = "Alpha FC";
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).not.toBe(0);
  });

  test("an app from before reading other devices' viewings still answers snapshot", async () => {
    const response = JSON.parse(snapshot(100, 10));
    response.result.guide.hub = {
      state: "ok",
      contactAgeSeconds: 180,
      sports: 2,
      sharing: true,
      sentAgeSeconds: 60,
    };
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual(response);
  });

  test("an app from before sharing Watch History still answers snapshot", async () => {
    const response = JSON.parse(snapshot(100, 10));
    response.result.guide.hub = {
      state: "ok",
      contactAgeSeconds: 180,
      sports: 2,
    };
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual(response);
  });

  test("an app from before Sport on Home still answers snapshot", async () => {
    const response = JSON.parse(snapshot(100, 10));
    response.result.guide.hub = { state: "ok", contactAgeSeconds: 180 };
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual(response);
  });

  test("an app from before the Hub still answers snapshot", async () => {
    const response = JSON.parse(snapshot(100, 10));
    delete response.result.guide.hub;
    const result = await withSocket(
      (socket) => socket.end(JSON.stringify(response) + "\n"),
      ["snapshot"],
    );
    expect(result.code).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual(response);
  });

  test("an app from before guide still answers snapshot and wait", async () => {
    const older = (time: number, frames: number) => {
      const response = JSON.parse(snapshot(time, frames));
      delete response.result.guide;
      return JSON.stringify(response) + "\n";
    };
    const shown = await withSocket(
      (socket) => socket.end(older(100, 10)),
      ["snapshot"],
    );
    expect(shown.code).toBe(0);
    expect(JSON.parse(shown.stdout)).toEqual(JSON.parse(older(100, 10)));

    let sample = 0;
    const waited = await withSocket((socket) => {
      sample += 1;
      socket.end(older(sample * 100, sample * 10));
    }, waitArgs);
    expect(waited.code).toBe(0);
  });

  test("just passes metacharacters as literal argv, not shell code", async () => {
    const directory = await mkdtemp(join(tmpdir(), "sparrow-argv-"));
    const marker = join(directory, "injected");
    const term = `News; touch ${marker}; $(touch ${marker}) 'quoted'`;
    let received: unknown;
    try {
      const result = await withSocket(
        (socket, request) => {
          received = request;
          socket.end(
            '{"ok":true,"result":{"_tag":"channels","channels":[]}}\n',
          );
        },
        ["search", term],
        true,
      );
      expect(result.code).toBe(0);
      expect(received).toEqual({ token, request: { _tag: "search", term } });
      await expect(access(marker)).rejects.toThrow();
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  });
});

const waitArgs = [
  "wait",
  "--media-advancing",
  "--timeout-ms",
  "250",
  "--interval-ms",
  "50",
];
function snapshot(time: number, frames: number, phase = "playing"): string {
  const response = structuredClone(fixture);
  response.result.diagnostics.phase = phase;
  (response.result.diagnostics as { media: unknown }).media = {
    paused: false,
    currentTimeMs: time,
    presentedFrames: frames,
    droppedVideoFrames: 0,
  };
  return JSON.stringify(response) + "\n";
}

type Result = { code: number; stdout: string; stderr: string };

function expectCliFailure(result: Result, tag: keyof typeof CLI_HINTS): void {
  expect(result.code).toBe(1);
  expect(JSON.parse(result.stdout)).toEqual({
    ok: false,
    error: { _tag: tag },
  });
  expect(result.stderr).toBe(`hint: ${CLI_HINTS[tag]}\n`);
}

async function run(
  args: string[],
  overrides: Record<string, string | undefined> = {},
  throughJust = false,
): Promise<Result> {
  const environment: Record<string, string | undefined> = {
    ...process.env,
    ...overrides,
  };
  for (const [key, value] of Object.entries(environment)) {
    if (value === undefined) delete environment[key];
  }
  const child = Bun.spawn(
    throughJust
      ? ["just", "--", "agent", ...args]
      : [process.execPath, cli, ...args],
    {
      cwd: resolve(import.meta.dir, "../.."),
      env: environment,
      stdout: "pipe",
      stderr: "pipe",
    },
  );
  const timeout = setTimeout(() => child.kill(), 3000);
  try {
    const [code, stdout, stderr] = await Promise.all([
      child.exited,
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
    ]);
    return { code, stdout, stderr };
  } finally {
    clearTimeout(timeout);
  }
}

async function withSocket(
  respond: (socket: Socket, request: unknown) => void,
  args: string[],
  throughJust = false,
  prepare: (path: string) => Promise<void> = async () => undefined,
): Promise<Result> {
  const directory = await mkdtemp(join(tmpdir(), "sparrow-cli-"));
  const path = join(directory, "agent.sock");
  const sockets = new Set<Socket>();
  const server = createServer((socket) => {
    sockets.add(socket);
    socket.on("error", () => undefined);
    let input = "";
    socket.on("data", (chunk) => {
      input += chunk.toString();
      if (input.includes("\n")) respond(socket, JSON.parse(input.trim()));
    });
    socket.on("close", () => sockets.delete(socket));
  });
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(path, resolve);
  });
  try {
    await prepare(path);
    const result = await run(
      args,
      { SPARROW_AGENT_SOCKET: path, SPARROW_AGENT_TOKEN: token },
      throughJust,
    );
    // Failures print only fixed text, never the secret or where it lives.
    expect(result.stderr).not.toContain(token);
    expect(result.stderr).not.toContain(directory);
    expect(result.stdout).not.toContain(token);
    return result;
  } finally {
    for (const socket of sockets) socket.destroy();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
}
