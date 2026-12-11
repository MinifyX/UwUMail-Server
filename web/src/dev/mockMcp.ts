/**
 * AI assistants over MCP for the pretend server: two connections, three approvals waiting (a mail,
 * deleting for good, the vacation reply) and a few conversations of activity. A token named with
 * "full" fails as if the limit of connections were reached.
 */

import type {
  AdminAiAccount,
  AiActivity,
  AiApproval,
  AiConnection,
  AiConnectionInput,
  AiView,
  McpPolicy,
  SharedAccess,
} from "@/features/ai/model";

type Handler = (body: unknown, params: string[], search: URLSearchParams) => [number, unknown];

const problem = (status: number, code: string, detail = code): [number, unknown] => [status, { code, detail }];
const now = () => Math.floor(Date.now() / 1000);
const DAY = 86_400;
const start = now();

let policy: McpPolicy = {
  enabled: true,
  callsPerMinute: 60,
  maxSearchHits: 50,
  maxChars: 20_000,
  imagePixels: 1600,
  imageBytes: 2 * 1024 * 1024,
  fileBytes: 25 * 1024 * 1024,
  maxIdsPerCall: 100,
  approvalsPerDay: 20,
  approvalsWaiting: 5,
  maxConnections: 10,
  sessionIdleMinutes: 30,
  connectionIdleDays: 30,
};
let enabled = true;
const blocked = new Set<string>();

const ALL_SCOPES = [
  "mcp:mail.read",
  "mcp:mail.write",
  "mcp:mail.send",
  "mcp:mail.delete",
  "mcp:calendar.read",
  "mcp:calendar.write",
  "mcp:calendar.invite",
  "mcp:contacts.read",
  "mcp:contacts.write",
  "mcp:rules.read",
  "mcp:rules.write",
  "mcp:rules.vacation",
  "mcp:prm.read",
  "mcp:prm.write",
  "mcp:news.read",
  "mcp:news.write",
];

const folders = [
  { id: 1, parentId: null, name: "Inbox", role: "inbox", hiddenAtFirst: false },
  { id: 2, parentId: null, name: "Drafts", role: "drafts", hiddenAtFirst: false },
  { id: 3, parentId: null, name: "Sent", role: "sent", hiddenAtFirst: false },
  { id: 4, parentId: null, name: "Archive", role: "archive", hiddenAtFirst: false },
  { id: 5, parentId: null, name: "Junk", role: "junk", hiddenAtFirst: true },
  { id: 6, parentId: null, name: "Trash", role: "trash", hiddenAtFirst: true },
  { id: 7, parentId: null, name: "Steuer", role: null, hiddenAtFirst: false },
];
const shared = [{ ownerId: 40, login: "verein@uwu.example", name: "UwU Verein" }];

let nextId = 20;
let connections: AiConnection[] = [
  {
    id: 11,
    name: "Claude",
    kind: "oauth",
    scopes: ["mcp:mail.read", "mcp:mail.write", "mcp:mail.send", "mcp:calendar.read"],
    folders: { hidden: [5, 6] },
    shared: { "40": "read" },
    createdAt: start - 12 * DAY,
    lastUsedAt: start - 3600,
    clientName: "Claude",
    endsAt: start - 3600 + 30 * DAY,
  },
  {
    id: 12,
    name: "n8n",
    kind: "token",
    scopes: ["mcp:mail.read", "mcp:rules.read", "mcp:rules.vacation"],
    folders: { hidden: [5, 6, 7] },
    shared: {},
    createdAt: start - 40 * DAY,
    lastUsedAt: start - 9 * DAY,
    clientName: null,
    endsAt: start - 9 * DAY + 30 * DAY,
  },
];

let approvals: AiApproval[] = [
  {
    id: 17,
    connectionId: 11,
    connection: "Claude",
    kind: "send",
    status: "pending",
    details: {
      summary: "Claude wants to send a mail to sam@example.net: Re: Invoice 1234",
      emailId: "M88",
      from: { name: "Lorin", email: "lorin@uwu.example" },
      sendAs: "self",
      to: [{ name: "Sam", email: "sam@example.net", known: false }],
      cc: [{ name: "Leni", email: "leni@uwu.example", known: true }],
      bcc: [],
      subject: "Re: Invoice 1234",
      text: "Hi Sam,\n\nthanks, the invoice is paid. <b>This is not bold</b>, it is plain text.\n\nLorin",
      attachments: [{ name: "receipt.pdf", type: "application/pdf", size: 48_213 }],
    },
    createdAt: start - 600,
    expiresAt: start - 600 + DAY,
    decidedAt: null,
    activityId: 104,
    outcome: null,
  },
  {
    id: 18,
    connectionId: 11,
    connection: "Claude",
    kind: "delete",
    status: "pending",
    details: {
      emails: [
        { id: "M12", from: "newsletter@shop.example", subject: "Last chance!", receivedAt: "2026-11-02T08:00:00Z" },
        {
          id: "M13",
          from: { name: "Shop", email: "newsletter@shop.example" },
          subject: "Our deals",
          receivedAt: "2026-11-09T08:00:00Z",
        },
      ],
    },
    createdAt: start - 300,
    expiresAt: start - 300 + DAY,
    decidedAt: null,
    activityId: null,
    outcome: null,
  },
  {
    id: 19,
    connectionId: 12,
    connection: "n8n",
    kind: "vacation",
    status: "pending",
    details: {
      isEnabled: true,
      fromDate: "2026-12-20T00:00:00Z",
      toDate: "2027-01-06T00:00:00Z",
      subject: "Away until 6 January",
      textBody: "I'm away and read mail after 6 January.\nUrgent: leni@uwu.example",
    },
    createdAt: start - 120,
    expiresAt: start - 120 + DAY,
    decidedAt: null,
    activityId: null,
    outcome: null,
  },
  {
    id: 15,
    connectionId: 11,
    connection: "Claude",
    kind: "invite",
    status: "declined",
    details: {
      title: "Team lunch",
      start: "2026-12-05T12:00:00Z",
      duration: "PT1H",
      attendees: [{ name: "Sam", email: "sam@example.net", known: false }],
    },
    createdAt: start - 3 * DAY,
    expiresAt: start - 2 * DAY,
    decidedAt: start - 3 * DAY + 600,
    activityId: null,
    outcome: null,
  },
];

const activity: AiActivity[] = [
  ["s-b", 11, "Claude", 600, "send_draft", ["M88"], "pending", false],
  ["s-b", 11, "Claude", 700, "write_draft", ["M88"], "ok", true],
  ["s-b", 11, "Claude", 800, "move_mail", ["M12", "M13", "M14"], "ok", true],
  ["s-b", 11, "Claude", 900, "search_mail", [], "ok", false],
  ["s-a", 12, "n8n", 9 * DAY, "set_vacation", [], "pending", false],
  ["s-a", 12, "n8n", 9 * DAY + 60, "get_vacation", [], "ok", false],
  ["s-c", 11, "Claude", 10 * DAY, "add_label", ["M3"], "ok", false],
].map(([session, connectionId, connection, ago, tool, ids, result, undoable], index) => ({
  id: 100 + index,
  connectionId: connectionId as number,
  connection: connection as string,
  session: session as string,
  at: start - (ago as number),
  tool: tool as string,
  ids: ids as string[],
  result: result as string,
  locked: false,
  undoable: undoable as boolean,
  undoneAt: null,
  undoNote: null,
}));

function view(): AiView {
  return {
    enabled,
    adminBlocked: blocked.has("lorin@uwu.example"),
    serverEnabled: policy.enabled,
    available: true,
    allowed: enabled && policy.enabled && !blocked.has("lorin@uwu.example"),
    endpoint: `${window.location.origin}/mcp`,
    scopes: ALL_SCOPES,
    connectionIdleDays: policy.connectionIdleDays,
    maxConnections: policy.maxConnections,
    folders,
    shared,
  };
}

/** Write scopes bring their read scope, as the server does. */
function expand(scopes: string[]): string[] {
  const set = new Set<string>();
  for (const scope of scopes) {
    if (!ALL_SCOPES.includes(scope)) continue;
    set.add(scope);
    set.add(scope.replace(/\.\w+$/, ".read"));
  }
  return ALL_SCOPES.filter((scope) => set.has(scope));
}

function withEnd(connection: AiConnection): AiConnection {
  return { ...connection, endsAt: (connection.lastUsedAt ?? connection.createdAt) + policy.connectionIdleDays * DAY };
}

function token(): string {
  const letters = "abcdefghjkmnpqrstuvwxyz23456789";
  return `uwu_mcp_${Array.from({ length: 32 }, () => letters[Math.floor(Math.random() * letters.length)]).join("")}`;
}

function approvalOf(raw: string) {
  const id = Number(raw.replace(/^q/, ""));
  return approvals.find((approval) => approval.id === id);
}

/** The admin's switch for one account, from the person page's PATCH. */
export function mockSetMcpBlocked(login: string, on: boolean) {
  if (on) blocked.add(login);
  else blocked.delete(login);
}

export const mcpMockRoutes: [string, RegExp, Handler][] = [
  ["GET", /^\/api\/account\/ai$/, () => [200, view()]],
  [
    "PUT",
    /^\/api\/account\/ai$/,
    (body) => {
      enabled = Boolean((body as { enabled: boolean }).enabled);
      return [200, view()];
    },
  ],
  ["GET", /^\/api\/account\/ai\/connections$/, () => [200, connections.map(withEnd)]],
  [
    "POST",
    /^\/api\/account\/ai\/connections$/,
    (body) => {
      const input = body as AiConnectionInput;
      if (!view().allowed) return problem(409, "aiAccessOff");
      if (input.name.includes("full") || connections.length >= policy.maxConnections) {
        return problem(409, "tooManyConnections");
      }
      const scopes = expand(input.scopes);
      if (scopes.length === 0) return problem(422, "invalid", "choose at least one scope");
      const connection: AiConnection = withEnd({
        id: nextId++,
        name: input.name.trim(),
        kind: "token",
        scopes,
        folders: input.folders,
        shared: input.shared,
        createdAt: now(),
        lastUsedAt: null,
        clientName: null,
        endsAt: 0,
      });
      connections = [connection, ...connections];
      return [201, { connection, secret: token() }];
    },
  ],
  [
    "PATCH",
    /^\/api\/account\/ai\/connections\/p?(\d+)$/,
    (body, [id]) => {
      const found = connections.find((connection) => connection.id === Number(id));
      if (!found) return problem(404, "notFound");
      const input = body as Partial<AiConnectionInput>;
      if (input.name !== undefined) found.name = input.name.trim();
      if (input.scopes !== undefined) found.scopes = expand(input.scopes);
      if (input.folders !== undefined) found.folders = input.folders;
      if (input.shared !== undefined) found.shared = input.shared as Record<string, SharedAccess>;
      return [200, withEnd(found)];
    },
  ],
  [
    "DELETE",
    /^\/api\/account\/ai\/connections\/p?(\d+)$/,
    (_, [id]) => {
      if (!connections.some((connection) => connection.id === Number(id))) return problem(404, "notFound");
      connections = connections.filter((connection) => connection.id !== Number(id));
      approvals = approvals.map((approval) =>
        approval.connectionId === Number(id) && approval.status === "pending"
          ? { ...approval, status: "expired", decidedAt: now() }
          : approval,
      );
      return [204, null];
    },
  ],
  ["GET", /^\/api\/account\/ai\/approvals$/, () => [200, approvals]],
  [
    "GET",
    /^\/api\/account\/ai\/approvals\/(q?\d+)$/,
    (_, [id]) => {
      const found = approvalOf(id!);
      return found ? [200, found] : problem(404, "notFound");
    },
  ],
  [
    "POST",
    /^\/api\/account\/ai\/approvals\/(q?\d+)$/,
    (body, [id]) => {
      const found = approvalOf(id!);
      if (!found) return problem(404, "notFound");
      if (found.status !== "pending") return problem(409, "notPending");
      const approve = Boolean((body as { approve: boolean }).approve);
      found.status = approve ? "approved" : "declined";
      found.decidedAt = now();
      return [200, { status: found.status, approval: found }];
    },
  ],
  [
    "GET",
    /^\/api\/account\/ai\/activity$/,
    (_, __, search) => {
      const connection = search.get("connection");
      const session = search.get("session");
      const list = activity
        .filter((entry) => !connection || entry.connectionId === Number(connection.replace(/^p/, "")))
        .filter((entry) => !session || entry.session === session)
        .sort((a, b) => b.at - a.at);
      return [200, list.slice(0, Number(search.get("limit") ?? 200))];
    },
  ],
  [
    "POST",
    /^\/api\/account\/ai\/activity\/undo-session$/,
    (body) => {
      const session = (body as { session: string }).session;
      const results = activity
        .filter((entry) => entry.session === session && entry.undoable)
        .map((entry) => {
          entry.undoable = false;
          entry.undoneAt = now();
          // The draft was changed since in the pretend world, so it is left alone.
          const undone = entry.tool !== "write_draft";
          entry.undoNote = undone ? "undone" : "changed";
          return { id: entry.id, undone, result: entry.undoNote };
        });
      return [200, { undone: results.filter((result) => result.undone).length, results }];
    },
  ],
  [
    "POST",
    /^\/api\/account\/ai\/activity\/(\d+)\/undo$/,
    (_, [id]) => {
      const entry = activity.find((candidate) => candidate.id === Number(id));
      if (!entry) return problem(404, "notFound");
      if (!entry.undoable) return [200, { id: entry.id, undone: false, result: "not_undoable" }];
      entry.undoable = false;
      entry.undoneAt = now();
      entry.undoNote = "undone";
      return [200, { id: entry.id, undone: true, result: "undone" }];
    },
  ],
  ["GET", /^\/api\/admin\/ai\/mcp$/, () => [200, policy]],
  [
    "PUT",
    /^\/api\/admin\/ai\/mcp$/,
    (body) => {
      const next = body as McpPolicy;
      if (next.callsPerMinute < 1 || next.callsPerMinute > 1000) {
        return problem(422, "invalid", "callsPerMinute must be between 1 and 1000");
      }
      policy = { ...policy, ...next };
      return [200, policy];
    },
  ],
  [
    "GET",
    /^\/api\/admin\/people\/([^/]+)\/ai$/,
    (_, [login]) => {
      const mine = login === "lorin@uwu.example";
      const today = Math.floor(start / DAY);
      const answer: AdminAiAccount = {
        serverEnabled: policy.enabled,
        available: true,
        enabled: mine ? enabled : login!.startsWith("leni"),
        adminBlocked: blocked.has(login!),
        connections: mine
          ? connections.map(({ id, name, kind, clientName, createdAt, lastUsedAt }) => ({
              id,
              name,
              kind,
              clientName,
              createdAt,
              lastUsedAt,
              endsAt: (lastUsedAt ?? createdAt) + policy.connectionIdleDays * DAY,
            }))
          : [],
        callsPerDay: mine
          ? [12, 0, 40, 7, 3].flatMap((calls, index) => (calls ? [{ day: today - 4 + index, calls }] : []))
          : [],
      };
      return [200, answer];
    },
  ],
  [
    "DELETE",
    /^\/api\/admin\/people\/([^/]+)\/ai\/connections\/(\d+)$/,
    (_, [, id]) => {
      connections = connections.filter((connection) => connection.id !== Number(id));
      return [204, null];
    },
  ],
];
