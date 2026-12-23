#!/usr/bin/env node
// Runs Google's Default Media Receiver on this computer: a TV to cast to
// without a TV. It loads Google's own page in headless Chromium and stands in
// for the device around it, which no real sender app would trust.
//
//   node scripts/debug/cast-receiver.mjs [port]
//
// A Chromium with H.264 is needed, from PATH or in CHROME. Commands on stdin:
// `shot FILE` saves the TV's screen, `state` prints the video's state, `play`
// and `pause` use the TV's remote, `hang` stops the picture without telling the
// player, `quit` ends.
import { execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import tls from "node:tls";

const port = Number(process.argv[2] ?? 8009);
const chrome = process.env.CHROME ?? "chromium";
const PAGE =
  "https://www.gstatic.com/cast/sdk/default_receiver/1.0/app.html?skin=https://www.gstatic.com/eureka/player/0000/skins/cast/skin.css";
const NS = "urn:x-cast:com.google.cast.";
const APP = "CC1AD845";
const TRANSPORT = "player";
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "cast-receiver-"));

// The channel's one message type, `CastMessage` from cast_channel.proto.
const varint = (value) => {
  const bytes = [];
  for (; value > 127; value = Math.floor(value / 128)) bytes.push((value % 128) | 128);
  return Buffer.from([...bytes, value]);
};
const encode = (source, destination, namespace, payload) => {
  const text = (tag, value) => {
    const bytes = Buffer.from(value);
    return Buffer.concat([Buffer.from([(tag << 3) | 2]), varint(bytes.length), bytes]);
  };
  const body = Buffer.concat([
    Buffer.from([8, 0]),
    text(2, source),
    text(3, destination),
    text(4, namespace),
    Buffer.from([40, 0]),
    text(6, payload),
  ]);
  const size = Buffer.alloc(4);
  size.writeUInt32BE(body.length);
  return Buffer.concat([size, body]);
};
const decode = (body) => {
  const fields = {};
  let at = 0;
  const number = () => {
    let value = 0;
    for (let scale = 1; ; scale *= 128) {
      const byte = body[at++];
      value += (byte & 127) * scale;
      if (byte < 128) return value;
    }
  };
  while (at < body.length) {
    const key = number();
    if ((key & 7) === 0) fields[key >> 3] = number();
    else {
      const size = number();
      fields[key >> 3] = body.subarray(at, (at += size)).toString();
    }
  }
  return { source: fields[2], destination: fields[3], namespace: fields[4], payload: fields[6] };
};

const senders = new Map();
const volume = { level: 0.4, muted: false, controlType: "attenuation", stepInterval: 0.05 };
let browser;
let page;
let running = false;
let session = "";

const reply = (sender, source, namespace, message) =>
  senders.get(sender)?.write(encode(source, sender, NS + namespace, JSON.stringify(message)));
const status = (requestId = 0) => ({
  type: "RECEIVER_STATUS",
  requestId,
  status: {
    applications: session
      ? [{
          appId: APP,
          displayName: "Default Media Receiver",
          sessionId: session,
          transportId: TRANSPORT,
          // The page has to load before it takes media messages.
          namespaces: running ? [{ name: NS + "media" }] : [],
        }]
      : [],
    volume,
  },
});
const announce = () => {
  for (const sender of senders.keys()) reply(sender, "receiver-0", "receiver", status());
};

// The page talks to its device over a local WebSocket.
const toPage = (namespace, senderId, data) => {
  const text = Buffer.from(JSON.stringify({ namespace: NS + namespace, senderId, data: JSON.stringify(data) }));
  const head =
    text.length < 126 ? [0x81, text.length] : [0x81, 126, text.length >> 8, text.length & 255];
  page?.write(Buffer.concat([Buffer.from(head), text]));
};
const fromPage = (text) => {
  const { namespace, senderId, data } = JSON.parse(text);
  if (namespace === NS + "system") {
    if (JSON.parse(data).type !== "ready") return;
    toPage("system", "SystemSender", {
      type: "ready",
      applicationId: APP,
      applicationName: "Default Media Receiver",
      sessionId: session,
      launchingSenderId: [...senders.keys()][0],
      deviceCapabilities: { display_supported: true },
      messagesVersion: "1.0",
      version: "debug",
    });
    toPage("system", "SystemSender", { type: "visibilitychanged", visible: true });
    for (const sender of senders.keys())
      toPage("system", "SystemSender", { type: "senderconnected", senderId: sender, userAgent: "debug" });
    running = true;
    return;
  }
  const targets = senderId === "*:*" ? senders.keys() : [senderId];
  for (const sender of targets) senders.get(sender)?.write(encode(TRANSPORT, sender, namespace, data));
};
http
  .createServer()
  .on("upgrade", (request, socket) => {
    page = socket;
    const accept = crypto
      .createHash("sha1")
      .update(request.headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11")
      .digest("base64");
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    let buffer = Buffer.alloc(0);
    socket.on("error", () => {});
    socket.on("data", (chunk) => {
      buffer = Buffer.concat([buffer, chunk]);
      while (buffer.length >= 6) {
        let size = buffer[1] & 127;
        let at = 2;
        if (size === 126) [size, at] = [buffer.readUInt16BE(2), 4];
        else if (size === 127) [size, at] = [Number(buffer.readBigUInt64BE(2)), 10];
        if (buffer.length < at + 4 + size) return;
        const mask = buffer.subarray(at, at + 4);
        const text = Buffer.from(buffer.subarray(at + 4, at + 4 + size)).map((byte, i) => byte ^ mask[i & 3]);
        const kind = buffer[0] & 15;
        buffer = buffer.subarray(at + 4 + size);
        if (kind === 1) fromPage(Buffer.from(text).toString());
      }
    });
  })
  .listen(8008, "127.0.0.1");

const pending = new Map();
let devtools;
let calls = 0;
const call = (method, params = {}) =>
  new Promise((resolve) => {
    pending.set(++calls, resolve);
    devtools.send(JSON.stringify({ id: calls, method, params }));
  });
const launch = async () => {
  session = crypto.randomUUID();
  announce();
  browser = spawn(
    chrome,
    [
      "--headless=new",
      "--remote-debugging-port=9333",
      `--user-data-dir=${scratch}/profile`,
      "--no-first-run",
      "--window-size=1280,720",
      "--autoplay-policy=no-user-gesture-required",
      // Google's page is https, and a Cast device lets it reach the network.
      "--allow-running-insecure-content",
      "--disable-features=LocalNetworkAccessChecks,LocalNetworkAccessChecksWebSockets",
      "about:blank",
    ],
    { stdio: "ignore" },
  );
  for (let attempt = 0; attempt < 50; attempt += 1) {
    await new Promise((resolve) => setTimeout(resolve, 200));
    try {
      const pages = await (await fetch("http://127.0.0.1:9333/json")).json();
      devtools = new WebSocket(pages.find((entry) => entry.type === "page").webSocketDebuggerUrl);
      await new Promise((resolve, reject) => ([devtools.onopen, devtools.onerror] = [resolve, reject]));
      devtools.onmessage = ({ data }) => {
        const { id, result } = JSON.parse(data);
        pending.get(id)?.(result);
        pending.delete(id);
      };
      return call("Page.navigate", { url: PAGE });
    } catch {
      // Chromium is still starting.
    }
  }
  throw new Error("Chromium did not start");
};
const close = () => {
  browser?.kill();
  [browser, page, running, session] = [undefined, undefined, false, ""];
  announce();
};

const receive = (sender, { source, destination, namespace, payload }) => {
  const message = JSON.parse(payload);
  if (namespace === NS + "tp.heartbeat") {
    if (message.type === "PING") reply(source, destination, "tp.heartbeat", { type: "PONG" });
  } else if (namespace === NS + "tp.connection") {
    if (message.type === "CONNECT") senders.set(source, sender);
  } else if (destination === "receiver-0") {
    if (message.type !== "GET_STATUS") console.log("receiver", message.type, JSON.stringify(message.volume ?? ""));
    if (message.type === "LAUNCH" && !session) launch();
    if (message.type === "STOP") close();
    if (message.type === "SET_VOLUME") Object.assign(volume, message.volume);
    reply(source, "receiver-0", "receiver", status(message.requestId));
  } else {
    if (message.type !== "GET_STATUS") console.log("player", message.type, message.media?.metadata?.title ?? "");
    toPage("media", source, message);
  }
};
execFileSync("openssl", [
  ..."req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=cast-receiver".split(" "),
  ...["-keyout", `${scratch}/key.pem`, "-out", `${scratch}/cert.pem`],
], { stdio: "ignore" });
tls
  .createServer(
    { key: fs.readFileSync(`${scratch}/key.pem`), cert: fs.readFileSync(`${scratch}/cert.pem`) },
    (socket) => {
      let buffer = Buffer.alloc(0);
      socket.on("error", () => {});
      socket.on("close", () => {
        for (const [id, sender] of senders) if (sender === socket) senders.delete(id);
      });
      socket.on("data", (chunk) => {
        buffer = Buffer.concat([buffer, chunk]);
        while (buffer.length >= 4 && buffer.length >= 4 + buffer.readUInt32BE(0)) {
          const size = buffer.readUInt32BE(0);
          receive(socket, decode(buffer.subarray(4, 4 + size)));
          buffer = buffer.subarray(4 + size);
        }
      });
    },
  )
  .listen(port, "127.0.0.1", () => console.log(`Cast receiver ready on 127.0.0.1:${port}`));

const VIDEO = 'document.querySelector("cast-media-player")?.shadowRoot?.querySelector("video")';
const PLAYER = "cast.framework.CastReceiverContext.getInstance().getPlayerManager()";
const evaluate = async (expression) => (await call("Runtime.evaluate", { expression })).result.value;
const quit = () => {
  browser?.kill();
  setTimeout(() => {
    fs.rmSync(scratch, { recursive: true, force: true });
    process.exit();
  }, 300);
};
process.on("SIGTERM", quit);
process.on("SIGINT", quit);
readline.createInterface({ input: process.stdin }).on("line", async (line) => {
  const [command, file] = line.split(" ");
  if (command === "quit") quit();
  else if (!devtools || !session) console.log("no player");
  else if (command === "shot") {
    const { data } = await call("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(file, Buffer.from(data, "base64"));
    console.log("saved", file);
  } else if (command === "state") {
    console.log(await evaluate(`(() => { const v = ${VIDEO}; return v ? JSON.stringify({
      time: v.currentTime, paused: v.paused, width: v.videoWidth, height: v.videoHeight,
      frames: v.getVideoPlaybackQuality().totalVideoFrames, audioBytes: v.webkitAudioDecodedByteCount,
    }) : "no video"; })()`));
  } else if (command === "hang") await evaluate(`${VIDEO}.pause()`);
  else if (command === "play" || command === "pause") await evaluate(`${PLAYER}.${command}()`);
});
