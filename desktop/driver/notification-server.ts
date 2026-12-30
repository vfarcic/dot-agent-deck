// Issue #3099 — a stand-in for the desktop's notification server, on a session
// bus of its own.
//
// On Linux the app posts its notifications by calling `Notify` on
// `org.freedesktop.Notifications`, and learns of a click from the server's
// `ActionInvoked` signal. xvfb has no such server, and the operator's real one
// must neither show a test's notifications nor be clicked by one, so a scenario
// runs the app against a private `dbus-daemon` and this server on it. It speaks
// the D-Bus wire format directly, only as much of it as those messages need, so
// the tier gains no dependency.

import { type ChildProcess, spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { connect, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { waitFor } from "./harness.ts";

const NAME = "org.freedesktop.Notifications";
const PATH = "/org/freedesktop/Notifications";

const CALL = 1;
const REPLY = 2;
const ERROR = 3;
const SIGNAL = 4;

/** What a header field is, by the number the D-Bus specification gives it. */
const FIELD = { path: 1, interface: 2, member: 3, error: 4, replyTo: 5, destination: 6, sender: 7, signature: 8 } as const;
type Fields = Partial<Record<keyof typeof FIELD, string | number>>;
const FIELD_TYPE: Record<keyof typeof FIELD, string> = {
  path: "o", interface: "s", member: "s", error: "s", replyTo: "u", destination: "s", sender: "s", signature: "g",
};

/** Little-endian D-Bus values, each aligned from the start of the buffer. */
class Writer {
  private bytes: number[] = [];
  align(to: number): this {
    while (this.bytes.length % to !== 0) this.bytes.push(0);
    return this;
  }
  byte(value: number): this {
    this.bytes.push(value);
    return this;
  }
  u32(value: number): this {
    this.align(4);
    const b = Buffer.alloc(4);
    b.writeUInt32LE(value);
    this.bytes.push(...b);
    return this;
  }
  string(value: string): this {
    const b = Buffer.from(value, "utf8");
    this.u32(b.length);
    this.bytes.push(...b, 0);
    return this;
  }
  signature(value: string): this {
    this.bytes.push(value.length, ...Buffer.from(value, "ascii"), 0);
    return this;
  }
  get length(): number {
    return this.bytes.length;
  }
  done(): Buffer {
    return Buffer.from(this.bytes);
  }
}

class Reader {
  private readonly bytes: Buffer;
  at: number;
  constructor(bytes: Buffer, at = 0) {
    this.bytes = bytes;
    this.at = at;
  }
  align(to: number): this {
    this.at = Math.ceil(this.at / to) * to;
    return this;
  }
  byte(): number {
    return this.bytes[this.at++];
  }
  u32(): number {
    this.align(4);
    this.at += 4;
    return this.bytes.readUInt32LE(this.at - 4);
  }
  string(): string {
    const length = this.u32();
    this.at += length + 1;
    return this.bytes.toString("utf8", this.at - length - 1, this.at - 1);
  }
  signature(): string {
    const length = this.byte();
    this.at += length + 1;
    return this.bytes.toString("ascii", this.at - length - 1, this.at - 1);
  }
}

function message(type: number, serial: number, fields: Fields, body: Buffer = Buffer.alloc(0)): Buffer {
  const header = new Writer();
  for (const [name, value] of Object.entries(fields) as [keyof typeof FIELD, string | number][]) {
    header.align(8).byte(FIELD[name]).signature(FIELD_TYPE[name]);
    if (typeof value === "number") header.u32(value);
    else if (FIELD_TYPE[name] === "g") header.signature(value);
    else header.string(value);
  }
  // The fields start at byte 16, a multiple of 8, so their own alignment holds.
  const list = header.done();
  const start = new Writer().byte("l".charCodeAt(0)).byte(type).byte(0).byte(1).u32(body.length).u32(serial).u32(list.length);
  const padding = Buffer.alloc((8 - ((start.length + list.length) % 8)) % 8);
  return Buffer.concat([start.done(), list, padding, body]);
}

type Received = { type: number; serial: number; fields: Fields; body: Buffer };

/** The first whole message in `bytes` and its length, or `undefined` until it has all arrived. */
function received(bytes: Buffer): { message: Received; length: number } | undefined {
  if (bytes.length < 16) return undefined;
  if (bytes[0] !== "l".charCodeAt(0)) throw new Error("a big-endian D-Bus message, which this server does not read");
  const bodyLength = bytes.readUInt32LE(4);
  const listEnd = 16 + bytes.readUInt32LE(12);
  const bodyStart = Math.ceil(listEnd / 8) * 8;
  if (bytes.length < bodyStart + bodyLength) return undefined;
  const reader = new Reader(bytes, 16);
  const fields: Fields = {};
  while (reader.at < listEnd) {
    const code = reader.align(8).byte();
    const type = reader.signature();
    const value = type === "u" ? reader.u32() : type === "g" ? reader.signature() : reader.string();
    const name = (Object.keys(FIELD) as (keyof typeof FIELD)[]).find((key) => FIELD[key] === code);
    if (name) fields[name] = value;
  }
  return {
    message: { type: bytes[1], serial: bytes.readUInt32LE(8), fields, body: Buffer.from(bytes.subarray(bodyStart, bodyStart + bodyLength)) },
    length: bodyStart + bodyLength,
  };
}

/** One notification an app posted. */
export type Posted = { id: number; summary: string; body: string; actions: string[] };

export class NotificationServer {
  /** The `DBUS_SESSION_BUS_ADDRESS` that puts a process on this server's bus. */
  readonly address: string;
  /** What has been posted, oldest first. */
  readonly posted: Posted[] = [];
  private readonly dir: string;
  private readonly daemon: ChildProcess;
  private socket!: Socket;
  private serial = 0;
  private failure?: Error;

  private constructor() {
    this.dir = mkdtempSync(join(tmpdir(), "dad-notify-"));
    this.address = `unix:path=${join(this.dir, "bus")}`;
    // No service directories, so nothing the app or WebKit asks this bus for
    // can start one of the operator's own session services.
    const config = join(this.dir, "bus.conf");
    writeFileSync(config, `<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>${this.address}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
`);
    this.daemon = spawn("dbus-daemon", [`--config-file=${config}`, "--nofork"], { stdio: "ignore" });
    this.daemon.on("error", (error) => { this.failure = new Error(`dbus-daemon did not start: ${error.message}`); });
  }

  static async start(): Promise<NotificationServer> {
    const server = new NotificationServer();
    try {
      await server.join();
    } catch (error) {
      await server.stop();
      throw error;
    }
    return server;
  }

  /** Connect to the bus, authenticate, and own the notification server's name. */
  private async join(): Promise<void> {
    this.socket = await waitFor("the private session bus to accept a connection", async () => {
      if (this.failure) return this.failure;
      return new Promise<Socket | undefined>((resolve) => {
        const socket = connect(join(this.dir, "bus"));
        socket.once("connect", () => resolve(socket));
        socket.once("error", () => resolve(undefined));
      });
    }).then((outcome) => {
      if (outcome instanceof Error) throw outcome;
      return outcome;
    });
    let pending: Buffer = Buffer.alloc(0);
    let authenticated = false;
    let owned = false;
    let requested = 0;
    this.socket.on("error", (error) => { this.failure ??= error; });
    this.socket.on("data", (chunk: Buffer) => {
      pending = Buffer.concat([pending, chunk]);
      if (!authenticated) {
        const end = pending.indexOf("\r\n");
        if (end < 0) return;
        const answer = pending.toString("ascii", 0, end);
        pending = pending.subarray(end + 2);
        if (!answer.startsWith("OK ")) {
          this.failure = new Error(`the private session bus refused the login: ${answer}`);
          return;
        }
        authenticated = true;
        this.socket.write("BEGIN\r\n");
        this.callBus("Hello");
        requested = this.callBus("RequestName", "su", new Writer().string(NAME).u32(0).done());
      }
      try {
        for (let next = received(pending); next; next = received(pending)) {
          pending = pending.subarray(next.length);
          if (next.message.type === REPLY && next.message.fields.replyTo === requested) {
            // 1 is DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER.
            owned = new Reader(next.message.body).u32() === 1;
          } else if (next.message.type === ERROR) {
            this.failure = new Error(`the private session bus answered ${next.message.fields.error}`);
          } else if (next.message.type === CALL) this.answer(next.message);
        }
      } catch (error) {
        this.failure = error as Error;
      }
    });
    const uid = Buffer.from(String(process.getuid?.() ?? 0), "ascii").toString("hex");
    this.socket.write(`\0AUTH EXTERNAL ${uid}\r\n`);
    await waitFor("the stand-in notification server to own its name", async () => this.failure !== undefined || owned);
    if (this.failure) throw this.failure;
  }

  private send(type: number, fields: Fields, body?: Buffer): number {
    this.serial += 1;
    this.socket.write(message(type, this.serial, fields, body));
    return this.serial;
  }

  private callBus(member: string, signature?: string, body?: Buffer): number {
    return this.send(CALL, {
      path: "/org/freedesktop/DBus", interface: "org.freedesktop.DBus", member, destination: "org.freedesktop.DBus",
      ...(signature ? { signature } : {}),
    }, body);
  }

  private answer(call: Received): void {
    const reply = { replyTo: call.serial, destination: call.fields.sender };
    if (call.fields.interface !== NAME || call.fields.member !== "Notify") {
      this.send(ERROR, { ...reply, error: "org.freedesktop.DBus.Error.UnknownMethod" });
      return;
    }
    // app_name, replaces_id, app_icon, summary, body, actions (then hints and timeout)
    const reader = new Reader(call.body);
    reader.string();
    reader.u32();
    reader.string();
    const [summary, body] = [reader.string(), reader.string()];
    const end = reader.u32() + reader.at;
    const actions: string[] = [];
    while (reader.at < end) actions.push(reader.string());
    const id = this.posted.length + 1;
    this.posted.push({ id, summary, body, actions });
    this.send(REPLY, { ...reply, signature: "u" }, new Writer().u32(id).done());
  }

  /**
   * The user clicks `notification`. As the Desktop Notifications Specification
   * has it, a click on the notification itself is the action `default`, and
   * only a notification that offered that action reports one: a click on any
   * other does nothing, which is what a real server does with it.
   */
  click(notification: Posted): void {
    if (!notification.actions.some((action, index) => index % 2 === 0 && action === "default")) return;
    this.send(SIGNAL, { path: PATH, interface: NAME, member: "ActionInvoked", signature: "us" },
      new Writer().u32(notification.id).string("default").done());
  }

  async stop(): Promise<void> {
    this.socket?.destroy();
    if (this.daemon.exitCode === null && this.daemon.signalCode === null && this.daemon.pid !== undefined) {
      const exited = new Promise((resolve) => this.daemon.once("exit", resolve));
      this.daemon.kill("SIGTERM");
      await exited;
    }
    rmSync(this.dir, { recursive: true, force: true });
  }
}
