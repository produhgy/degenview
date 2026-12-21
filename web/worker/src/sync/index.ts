// DegenView sync on D1: the server side of the app's sync engine (src/sync in the Rust app), in
// place of CloudKit. The app's own SQLite stays the source of truth; this keeps one zone of
// records per user, with change tags for conflicts and a change log for fetches. Its behaviour
// follows the test cloud the engine is written against (src/sync/transport/mock.rs).
//
// Routes, all POST with JSON bodies, mounted at /sync/v1 by the router:
//   account   -> { status: "available", user_hash }
//   zone      { op: "ensure" | "delete" } -> {}
//   send      { device, changes: Change[] } -> { saved, deleted, failed }
//   fetch     { device, token, catch_up } -> { records, deletions, zone_event, token, more }
// Payloads travel as base64. Change tags and tokens are plain integers.

import type { Identity } from "../auth";

/** What the sync routes need of the Worker's environment (`Env` in ../env has it). */
export interface SyncEnv {
  DB?: D1Database;
}

/**
 * The one account every signed-in caller shares. This deployment is one person's: the desktop
 * app signs in with the bearer token and the page with the token or, later, Cloudflare Access,
 * and all of them must see the same data. Keying by the Access email would split the desktop
 * (which has no email) from the browser.
 */
const ACCOUNT = "owner";

/** The kinds of failure the app's engine reacts to (ErrorKind on the Rust side). */
type ErrorKind = "server_record_changed" | "unknown_item" | "zone_not_found" | "too_large" | "unknown";

interface WireRecord {
  name: string;
  schema_version: number;
  revision: number;
  origin_device: string;
  modified_ms: number;
  payload: string;
  tag: number;
}

interface Change {
  seq: number;
  name: string;
  op: "save" | "delete";
  /** For a save: the record. */
  record?: Omit<WireRecord, "name" | "tag">;
  /** For a save: the change tag of the version it replaces; absent for a record new to the cloud. */
  tag?: number | null;
}

/** Records per fetch response. The engine applies each page as it comes. */
const FETCH_PAGE = 200;
/** A record payload above this is refused as too large (CloudKit's limit is 1 MB a record). */
const MAX_PAYLOAD = 1_000_000;

export async function handleSync(
  request: Request,
  env: SyncEnv,
  identity: Identity,
  account: string = ACCOUNT,
): Promise<Response> {
  if (request.method !== "POST") return json({ error: "method" }, 405);
  if (!env.DB) return json({ error: "no D1 database is bound as DB" }, 503);
  const db = env.DB;
  // Who signed in is the router's business; see ACCOUNT.
  void identity;
  const user = account;
  // Mounted wherever the router puts it (/sync/v1 or /api/sync/v1): only what follows counts.
  const route = new URL(request.url).pathname.replace(/^.*?\/sync\/v1\/?/, "");
  let body: any;
  try {
    body = await request.json();
  } catch {
    body = {};
  }
  switch (route) {
    case "account":
      return json({ status: "available", user_hash: await userHash(user) });
    case "zone":
      if (body.op === "delete") {
        await deleteZone(db, user);
      } else {
        await db.prepare(
          "INSERT INTO sync_zone (user, present) VALUES (?1, 1) ON CONFLICT (user) DO UPDATE SET present = 1",
        )
          .bind(user)
          .run();
      }
      return json({});
    case "send":
      return json(await send(db, user, String(body.device ?? ""), Array.isArray(body.changes) ? body.changes : []));
    case "fetch":
      return json(await fetchChanges(db, user, String(body.device ?? ""), Number(body.token ?? 0), Boolean(body.catch_up)));
    default:
      return json({ error: "not found" }, 404);
  }
}

/** A stable, opaque id for the account: the engine binds a database to it. */
async function userHash(user: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(`degenview-sync:${user}`));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function deleteZone(db: D1Database, user: string) {
  await db.batch([
    db.prepare("DELETE FROM sync_record WHERE user = ?1").bind(user),
    db.prepare("DELETE FROM sync_change WHERE user = ?1").bind(user),
    db.prepare("INSERT INTO sync_change (user, name, writer, kind) VALUES (?1, '', '', 'zone_deleted')").bind(user),
    db
      .prepare("INSERT INTO sync_zone (user, present) VALUES (?1, 0) ON CONFLICT (user) DO UPDATE SET present = 0")
      .bind(user),
  ]);
}

/** A new change tag. Only equality matters, so a random safe integer will do. */
function newTag(): number {
  const words = crypto.getRandomValues(new Uint32Array(2));
  return (words[0]! & 0x1fffff) * 0x1_0000_0000 + words[1]! + 1;
}

async function readRecord(db: D1Database, user: string, name: string): Promise<WireRecord | null> {
  const row = await db
    .prepare(
      "SELECT name, schema_version, revision, origin_device, modified_ms, payload, tag FROM sync_record WHERE user = ?1 AND name = ?2",
    )
    .bind(user, name)
    .first<any>();
  return row ? toWire(row) : null;
}

function toWire(row: any): WireRecord {
  return {
    name: row.name,
    schema_version: row.schema_version,
    revision: row.revision,
    origin_device: row.origin_device,
    modified_ms: row.modified_ms,
    payload: toBase64(new Uint8Array(row.payload)),
    tag: row.tag,
  };
}

async function send(db: D1Database, user: string, device: string, changes: Change[]) {
  const saved: { seq: number; name: string; tag: number }[] = [];
  const deleted: { seq: number; name: string }[] = [];
  const failed: { seq: number; name: string; kind: ErrorKind; message: string; server_record?: WireRecord }[] = [];
  const zone = await db.prepare("SELECT present FROM sync_zone WHERE user = ?1").bind(user).first<{ present: number }>();
  if (zone && !zone.present) {
    for (const change of changes) {
      failed.push({ seq: change.seq, name: change.name, kind: "zone_not_found", message: "The zone does not exist." });
    }
    return { saved, deleted, failed };
  }
  // A write and its log entry land together, the entry only when the write changed a row
  // (changes() reads the statement before it, in the same transaction).
  const logIfWritten = (kind: string, name: string) =>
    db
      .prepare("INSERT INTO sync_change (user, name, writer, kind) SELECT ?1, ?2, ?3, ?4 WHERE changes() > 0")
      .bind(user, name, device, kind);
  for (const change of changes) {
    const name = String(change.name);
    if (change.op === "delete") {
      await db.batch([
        db.prepare("DELETE FROM sync_record WHERE user = ?1 AND name = ?2").bind(user, name),
        db.prepare("INSERT INTO sync_change (user, name, writer, kind) VALUES (?1, ?2, ?3, 'deleted')").bind(user, name, device),
      ]);
      deleted.push({ seq: change.seq, name });
      continue;
    }
    const record = change.record;
    if (!record) {
      failed.push({ seq: change.seq, name, kind: "unknown", message: "A save without a record." });
      continue;
    }
    const payload = fromBase64(record.payload);
    if (payload.byteLength > MAX_PAYLOAD) {
      failed.push({ seq: change.seq, name, kind: "too_large", message: "The record is too large." });
      continue;
    }
    const tag = newTag();
    const fields = [record.schema_version, record.revision, record.origin_device, record.modified_ms, payload, tag];
    const write =
      change.tag == null
        ? db
            .prepare(
              `INSERT INTO sync_record (user, name, schema_version, revision, origin_device, modified_ms, payload, tag)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT (user, name) DO NOTHING`,
            )
            .bind(user, name, ...fields)
        : db
            .prepare(
              `UPDATE sync_record SET schema_version = ?3, revision = ?4, origin_device = ?5, modified_ms = ?6,
               payload = ?7, tag = ?8 WHERE user = ?1 AND name = ?2 AND tag = ?9`,
            )
            .bind(user, name, ...fields, change.tag);
    const [result] = await db.batch([write, logIfWritten("saved", name)]);
    if (result && result.meta.changes > 0) {
      saved.push({ seq: change.seq, name, tag });
      continue;
    }
    const server = await readRecord(db, user, name);
    if (server) {
      failed.push({ seq: change.seq, name, kind: "server_record_changed", message: "The record changed in the cloud.", server_record: server });
    } else {
      failed.push({ seq: change.seq, name, kind: "unknown_item", message: "The record no longer exists in the cloud." });
    }
  }
  return { saved, deleted, failed };
}

async function fetchChanges(db: D1Database, user: string, device: string, token: number, catchUp: boolean) {
  const { results } = await db
    .prepare("SELECT seq, name, writer, kind FROM sync_change WHERE user = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3")
    .bind(user, token, FETCH_PAGE * 4)
    .all<{ seq: number; name: string; writer: string; kind: string }>();
  const names: string[] = [];
  let last = token;
  let more = false;
  let zoneAt = -1;
  let zoneEvent: string | null = null;
  for (const row of results) {
    if (names.length >= FETCH_PAGE && !names.includes(row.name)) {
      more = true;
      break;
    }
    last = row.seq;
    if (row.kind === "zone_deleted" || row.kind === "encrypted_reset") {
      zoneAt = row.seq;
      zoneEvent = row.kind === "zone_deleted" ? "deleted" : "encrypted_data_reset";
      continue;
    }
    if (row.kind === "saved" && row.seq > zoneAt) zoneEvent = null;
    // A catch-up from no checkpoint lists everything, this device's own writes included.
    if (row.writer === device && !catchUp) continue;
    if (!names.includes(row.name)) names.push(row.name);
  }
  if (!more && results.length === FETCH_PAGE * 4) more = true;
  const records: WireRecord[] = [];
  const deletions: string[] = [];
  for (let i = 0; i < names.length; i += 50) {
    const chunk = names.slice(i, i + 50);
    const placeholders = chunk.map((_, j) => `?${j + 2}`).join(",");
    const { results: rows } = await db
      .prepare(
        `SELECT name, schema_version, revision, origin_device, modified_ms, payload, tag FROM sync_record
         WHERE user = ?1 AND name IN (${placeholders})`,
      )
      .bind(user, ...chunk)
      .all<any>();
    const found = new Map(rows.map((row) => [row.name, row]));
    for (const name of chunk) {
      const row = found.get(name);
      if (row) records.push(toWire(row));
      else deletions.push(name);
    }
  }
  return { records, deletions, zone_event: zoneEvent, token: last, more };
}

function json(value: unknown, status = 200): Response {
  return new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } });
}

function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

function fromBase64(text: string): Uint8Array {
  const binary = atob(text);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}
