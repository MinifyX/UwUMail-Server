/** AI assistants over MCP (docs/mcp.md): what the portal shows of the switches, connections, approvals and activity. */

export const ACCOUNT_AI = "/api/account/ai";
export const ADMIN_MCP = "/api/admin/ai/mcp";

export const aiKey = ["account", "ai"] as const;
export const connectionsKey = ["account", "ai", "connections"] as const;
export const approvalsKey = ["account", "ai", "approvals"] as const;
export const activityKey = ["account", "ai", "activity"] as const;
export const adminMcpKey = ["admin", "ai", "mcp"] as const;
export const personAiKey = (login: string) => ["admin", "people", login, "ai"] as const;

/** What an assistant sees of one shared mailbox: what the person may, only reading, or nothing. */
export type SharedAccess = "same" | "read" | "off";
export const SHARED_ACCESS: SharedAccess[] = ["same", "read", "off"];

export interface AiFolder {
  id: number;
  parentId: number | null;
  name: string;
  role: string | null;
  /** Junk and Trash: hidden from a new connection at first. */
  hiddenAtFirst: boolean;
}

/** Someone who shares mailboxes with this person. */
export interface AiSharedOwner {
  ownerId: number;
  login: string;
  name: string;
}

/** My account → AI access. */
export interface AiView {
  /** The person's own switch. */
  enabled: boolean;
  /** The admin took it away from this account. */
  adminBlocked: boolean;
  /** The admin allows MCP on the server. */
  serverEnabled: boolean;
  /** A person with a mailbox; services and accounts without one never get MCP. */
  available: boolean;
  /** All of the above holds: assistants can connect now. */
  allowed: boolean;
  endpoint: string;
  /** The scopes this account may hand out, after its protocol switches. */
  scopes: string[];
  connectionIdleDays: number;
  maxConnections: number;
  folders: AiFolder[];
  shared: AiSharedOwner[];
}

export interface AiConnection {
  id: number;
  name: string;
  /** How it signed in. */
  kind: "token" | "oauth";
  scopes: string[];
  folders: { hidden: number[] };
  /** Owner account id → access; an owner not listed is "same". */
  shared: Record<string, SharedAccess>;
  createdAt: number;
  lastUsedAt: number | null;
  /** The name the client gave itself: its own claim, nobody checked it. */
  clientName: string | null;
  /** When it ends by itself without a request until then. */
  endsAt: number;
}

export interface AiConnectionInput {
  name: string;
  scopes: string[];
  folders: { hidden: number[] };
  shared: Record<string, SharedAccess>;
}

export interface AiTokenCreated {
  connection: AiConnection;
  /** Shown once. */
  secret: string;
}

export type ApprovalKind =
  "send" | "delete" | "emptyTrash" | "vacation" | "invite" | "respond" | "cancel" | "prmDelete";
export type ApprovalStatus = "pending" | "approved" | "declined" | "expired" | "changed" | "failed";

export interface AiApproval {
  id: number;
  connectionId: number;
  /** The connection's name, e.g. "Claude". */
  connection: string;
  kind: ApprovalKind;
  status: ApprovalStatus;
  /** Exactly what will happen (docs/jmap-mcp.md); text in it was written by others. */
  details: Record<string, unknown>;
  createdAt: number;
  expiresAt: number;
  decidedAt: number | null;
  activityId: number | null;
  outcome: string | null;
}

export interface AiDecision {
  status: ApprovalStatus;
  approval: AiApproval | null;
}

/** One tool call; never subjects, text or search words. */
export interface AiActivity {
  id: number;
  connectionId: number;
  connection: string;
  /** The conversation (MCP session). */
  session: string;
  at: number;
  tool: string;
  ids: string[];
  /** `ok`, `pending` or an error code. */
  result: string;
  locked: boolean;
  undoable: boolean;
  undoneAt: number | null;
  undoNote: string | null;
}

export interface UndoResult {
  id: number;
  undone: boolean;
  /** `undone`, or why it was left alone: `changed`, `gone`, `not_undoable`, `expired`, `already_undone`. */
  result: string;
}

export interface UndoSessionResult {
  undone: number;
  results: UndoResult[];
}

/** The admin's switch and limits. */
export interface McpPolicy {
  enabled: boolean;
  callsPerMinute: number;
  maxSearchHits: number;
  maxChars: number;
  imagePixels: number;
  imageBytes: number;
  fileBytes: number;
  maxIdsPerCall: number;
  approvalsPerDay: number;
  approvalsWaiting: number;
  maxConnections: number;
  sessionIdleMinutes: number;
  connectionIdleDays: number;
}

/** The limits as the admin card shows them: the field, its unit and its range. */
export const LIMITS: { key: Exclude<keyof McpPolicy, "enabled">; scale: number; min: number; max: number }[] = [
  { key: "callsPerMinute", scale: 1, min: 1, max: 1000 },
  { key: "maxSearchHits", scale: 1, min: 1, max: 50 },
  { key: "maxChars", scale: 1, min: 1000, max: 100_000 },
  { key: "imagePixels", scale: 1, min: 200, max: 4000 },
  { key: "imageBytes", scale: 1024, min: 64, max: 10 * 1024 },
  { key: "fileBytes", scale: 1024 * 1024, min: 1, max: 50 },
  { key: "maxIdsPerCall", scale: 1, min: 1, max: 500 },
  { key: "approvalsPerDay", scale: 1, min: 1, max: 200 },
  { key: "approvalsWaiting", scale: 1, min: 1, max: 50 },
  { key: "maxConnections", scale: 1, min: 1, max: 50 },
  { key: "sessionIdleMinutes", scale: 1, min: 5, max: 1440 },
  { key: "connectionIdleDays", scale: 1, min: 1, max: 365 },
];

/** One account on its admin page: switches, connections and calls per day, never the activity. */
export interface AdminAiAccount {
  serverEnabled: boolean;
  available: boolean;
  enabled: boolean;
  adminBlocked: boolean;
  connections: {
    id: number;
    name: string;
    kind: "token" | "oauth";
    clientName: string | null;
    createdAt: number;
    lastUsedAt: number | null;
    endsAt: number;
  }[];
  /** `day` counts days since 1970 (UTC). */
  callsPerDay: { day: number; calls: number }[];
}

// Scopes

/** The area of a scope: `mail` of `mcp:mail.send`. */
export function areaOf(scope: string): string {
  return scope.replace(/^mcp:/, "").split(".")[0] ?? "";
}

export function isRead(scope: string): boolean {
  return scope.endsWith(".read");
}

/** The scopes by area, in the order the server lists them. */
export function scopeGroups(scopes: string[]): { area: string; scopes: string[] }[] {
  const groups: { area: string; scopes: string[] }[] = [];
  for (const scope of scopes) {
    const area = areaOf(scope);
    const group = groups.find((candidate) => candidate.area === area);
    if (group) group.scopes.push(scope);
    else groups.push({ area, scopes: [scope] });
  }
  return groups;
}

/**
 * Switches a scope: a write scope brings its read scope along, and the read scope can't go while
 * another scope of its area is on.
 */
export function toggleScope(selected: string[], scope: string, on: boolean): string[] {
  const area = areaOf(scope);
  const read = `mcp:${area}.read`;
  if (on) return [...new Set([...selected, scope, read])];
  if (isRead(scope)) return selected.filter((s) => areaOf(s) !== area);
  return selected.filter((s) => s !== scope);
}

/** Whether the read scope is held on by another scope of its area. */
export function readImplied(selected: string[], scope: string): boolean {
  return isRead(scope) && selected.some((s) => areaOf(s) === areaOf(scope) && !isRead(s));
}

/** A new connection starts with reading mail and writing drafts, within what the account may. */
export function defaultScopes(available: string[]): string[] {
  return ["mcp:mail.read", "mcp:mail.write"].filter((scope) => available.includes(scope));
}

/** The approval id in an address: `17` or the JMAP form `q17`. */
export function approvalIdOf(raw: string): number | null {
  const match = /^q?(\d+)$/.exec(raw);
  return match ? Number(match[1]) : null;
}

// Approval details: text in them was written by others and is only ever shown as text.

export interface Address {
  name: string;
  email: string;
  known?: boolean;
}

/** An address however the details give it: a string, `{name, email}`, or a list of them. */
export function addressesOf(value: unknown): Address[] {
  if (Array.isArray(value)) return value.flatMap(addressesOf);
  if (typeof value === "string") return value ? [{ name: "", email: value }] : [];
  if (value && typeof value === "object") {
    const { name, email, known } = value as { name?: unknown; email?: unknown; known?: unknown };
    if (typeof email !== "string") return [];
    return [
      { name: typeof name === "string" ? name : "", email, known: typeof known === "boolean" ? known : undefined },
    ];
  }
  return [];
}

export function addressText(address: Address): string {
  return address.name && address.name !== address.email ? `${address.name} <${address.email}>` : address.email;
}

export function text(value: unknown): string {
  return typeof value === "string" ? value : typeof value === "number" ? String(value) : "";
}

/** A time in the details: Unix seconds or a date string; null when there is none. */
export function timeOf(value: unknown): number | null {
  if (typeof value === "number") return value;
  if (typeof value === "string" && value) {
    const ms = Date.parse(value);
    return Number.isNaN(ms) ? null : Math.floor(ms / 1000);
  }
  return null;
}

/** The entries of an activity log grouped by conversation, newest conversation first. */
export function byConversation(
  entries: AiActivity[],
): { session: string; connection: string; entries: AiActivity[] }[] {
  const groups: { session: string; connection: string; entries: AiActivity[] }[] = [];
  for (const entry of entries) {
    const group = groups.find((candidate) => candidate.session === entry.session);
    if (group) group.entries.push(entry);
    else groups.push({ session: entry.session, connection: entry.connection, entries: [entry] });
  }
  return groups;
}
