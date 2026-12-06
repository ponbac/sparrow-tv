#!/usr/bin/env bun
/**
 * Local CLI for Sparrow Agent Control. Talks JSON over a Unix socket to a
 * running Sparrow desktop that was started with SPARROW_AGENT_SOCKET and
 * SPARROW_AGENT_TOKEN. `just -- agent --help` (help.ts) is the documentation.
 */
import { connect } from "node:net";
import { env } from "node:process";
import {
  agentMediaAdvanced,
  parseAgentWireResponse,
  type AgentSnapshot,
  type AgentWireResponse,
} from "../../app/src/features/agent-control/agent-control-response";
import {
  APP_HINTS,
  CLI_HINTS,
  USAGE,
  WAIT_TIMEOUT_HINT,
  type CliErrorTag,
} from "./help";

type AgentRequest =
  | { readonly _tag: "ping" }
  | { readonly _tag: "search"; readonly term: string }
  | { readonly _tag: "tune"; readonly term: string }
  | { readonly _tag: "snapshot" }
  | { readonly _tag: "stop" };

interface WaitOptions {
  readonly phase: string | null;
  readonly mediaAdvancing: boolean;
  readonly timeoutMs: number;
  readonly intervalMs: number;
}

interface Connection {
  readonly socket: string;
  readonly token: string;
}

/** A CLI-side failure. It carries only a fixed tag, never a message. */
class CliFailure extends Error {
  constructor(readonly tag: CliErrorTag) {
    super(tag);
  }
}

async function main(argv: readonly string[]): Promise<number> {
  if (argv[0] === "--help" || argv[0] === "-h") {
    console.log(USAGE);
    return 0;
  }
  if (argv[0] === "wait") {
    const options = parseWait(argv.slice(1));
    return waitCommand(connection(), options);
  }
  const request = parseCommand(argv);
  const response = await rpc(connection(), request);
  return printResponse(response);
}

function parseCommand(argv: readonly string[]): AgentRequest {
  const command = argv[0];
  if (command === "ping" || command === "snapshot" || command === "stop") {
    if (argv.length === 1) return { _tag: command };
  }
  if (command === "search" || command === "tune") {
    const term = argv.slice(1).join(" ").trim();
    if (term.length > 0) return { _tag: command, term };
  }
  throw new CliFailure("usage");
}

function parseWait(argv: readonly string[]): WaitOptions {
  let phase: string | null = null;
  let mediaAdvancing = false;
  let timeoutMs = 30_000;
  let intervalMs = 500;
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    const next = argv[index + 1];
    if (flag === "--phase" && next !== undefined) {
      phase = next;
      index += 1;
    } else if (flag === "--timeout-ms" && next !== undefined) {
      timeoutMs = Number(next);
      index += 1;
    } else if (flag === "--interval-ms" && next !== undefined) {
      intervalMs = Number(next);
      index += 1;
    } else if (flag === "--media-advancing") {
      mediaAdvancing = true;
    } else {
      throw new CliFailure("invalid-wait");
    }
  }
  if (
    (phase === null && !mediaAdvancing) ||
    !Number.isFinite(timeoutMs) ||
    timeoutMs < 1 ||
    timeoutMs > 900_000 ||
    !Number.isFinite(intervalMs) ||
    intervalMs < 50 ||
    intervalMs > 10_000
  ) {
    throw new CliFailure("invalid-wait");
  }
  return { phase, mediaAdvancing, timeoutMs, intervalMs };
}

function connection(): Connection {
  const socket = env.SPARROW_AGENT_SOCKET;
  const token = env.SPARROW_AGENT_TOKEN;
  if (!socket || !token) throw new CliFailure("missing-environment");
  return { socket, token };
}

async function waitCommand(
  target: Connection,
  options: WaitOptions,
): Promise<number> {
  const deadline = performance.now() + options.timeoutMs;
  let last: AgentWireResponse | null = null;
  let previous: AgentSnapshot | null = null;
  while (performance.now() < deadline) {
    let response: AgentWireResponse;
    try {
      response = await rpc(target, { _tag: "snapshot" }, deadline);
    } catch (error) {
      if (error instanceof CliFailure && error.tag === "no-response") break;
      throw error;
    }
    last = response;
    if (performance.now() >= deadline) break;
    if (!response.ok) return printResponse(response);
    if (response.result._tag !== "snapshot")
      throw new CliFailure("invalid-response");
    const current = response.result;
    if (
      (options.phase === null ||
        current.diagnostics?.phase === options.phase) &&
      (!options.mediaAdvancing || agentMediaAdvanced(previous, current))
    ) {
      return printResponse(response);
    }
    previous = current;
    await sleep(
      Math.min(options.intervalMs, Math.max(0, deadline - performance.now())),
    );
  }
  printJson({ ok: false, error: { _tag: "timeout" }, last });
  printHint(WAIT_TIMEOUT_HINT);
  return 3;
}

function rpc(
  target: Connection,
  request: AgentRequest,
  deadline = performance.now() + 20_000,
): Promise<AgentWireResponse> {
  const payload = `${JSON.stringify({ token: target.token, request })}\n`;
  return new Promise((resolve, reject) => {
    const socket = connect(target.socket);
    const buffer = Buffer.alloc(256 * 1024);
    let length = 0;
    let connected = false;
    let settled = false;
    const finish = (result: AgentWireResponse | CliFailure) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      socket.destroy();
      if (result instanceof CliFailure) reject(result);
      else resolve(result);
    };
    const timer = setTimeout(
      () => finish(new CliFailure("no-response")),
      Math.max(0, deadline - performance.now()),
    );
    socket.once("connect", () => {
      connected = true;
      socket.write(payload, (error) => {
        if (error) finish(new CliFailure("transport"));
      });
    });
    socket.on("data", (chunk: Buffer) => {
      if (settled) return;
      if (performance.now() >= deadline)
        return finish(new CliFailure("no-response"));
      const newline = chunk.indexOf(10);
      const size = newline === -1 ? chunk.length : newline;
      if (length + size > buffer.length)
        return finish(new CliFailure("invalid-response"));
      chunk.copy(buffer, length, 0, size);
      length += size;
      if (newline === -1) return;
      try {
        const decoded: unknown = JSON.parse(buffer.toString("utf8", 0, length));
        const parsed = parseAgentWireResponse(decoded);
        const expected = {
          ping: "pong",
          search: "channels",
          tune: "tuned",
          snapshot: "snapshot",
          stop: "stopped",
        };
        if (
          parsed === null ||
          (parsed.ok && parsed.result._tag !== expected[request._tag])
        ) {
          finish(new CliFailure("invalid-response"));
        } else finish(parsed);
      } catch {
        finish(new CliFailure("invalid-response"));
      }
    });
    socket.once("end", () => finish(new CliFailure("closed")));
    socket.once("close", () => finish(new CliFailure("closed")));
    socket.once("error", (error: NodeJS.ErrnoException) => {
      const missing = error.code === "ENOENT" || error.code === "ECONNREFUSED";
      const tag = !connected && missing ? "no-listener" : "transport";
      finish(new CliFailure(tag));
    });
  });
}

function printResponse(response: AgentWireResponse): number {
  printJson(response);
  if (response.ok) return 0;
  printHint(APP_HINTS[response.error._tag]);
  return 2;
}

function printJson(value: unknown): void {
  console.log(JSON.stringify(value, null, 2));
}

function printHint(hint: string): void {
  console.error(`hint: ${hint}`);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

try {
  process.exit(await main(process.argv.slice(2)));
} catch (error) {
  // Only fixed tags leave this process: socket, JSON and argument errors can
  // carry the socket path, the token or catalog data.
  const tag = error instanceof CliFailure ? error.tag : "cli";
  printJson({ ok: false, error: { _tag: tag } });
  printHint(CLI_HINTS[tag]);
  process.exit(1);
}
