import type { Brand } from "@/state/brand";

/** The server's JSON API under /api. */

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    detail: string,
    /** What exactly is in the way, for the rules that say (such as the rows of a move). */
    readonly blockers?: unknown,
  ) {
    super(detail);
    this.name = "ApiError";
  }
}

let csrfToken: string | null = null;

/** The session's token for requests that change something; set after login and on start. */
export function setCsrfToken(token: string | null) {
  csrfToken = token;
}

export async function api<T>(path: string, options: { method?: string; body?: unknown } = {}): Promise<T> {
  const method = options.method ?? "GET";
  const headers: Record<string, string> = { Accept: "application/json" };
  // A file goes as it is, anything else as JSON.
  const file = options.body instanceof Blob ? options.body : null;
  if (file) headers["Content-Type"] = file.type || "application/octet-stream";
  else if (options.body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET" && csrfToken) headers["X-CSRF-Token"] = csrfToken;

  let response: Response;
  try {
    response = await fetch(path, {
      method,
      headers,
      body: file ?? (options.body === undefined ? undefined : JSON.stringify(options.body)),
      credentials: "same-origin",
    });
  } catch {
    throw new ApiError(0, "offline", "The server cannot be reached.");
  }
  if (response.status === 204) return undefined as T;
  const data: unknown = await response.json().catch(() => null);
  if (!response.ok) {
    const problem = (data ?? {}) as { code?: string; detail?: string; blockers?: unknown };
    // A body too big is turned away before the API sees it, so it comes without a code.
    const fallback = response.status === 413 ? "tooLarge" : "internal";
    throw new ApiError(
      response.status,
      problem.code ?? fallback,
      problem.detail ?? response.statusText,
      problem.blockers,
    );
  }
  return data as T;
}

export type Role = "admin" | "user" | "service";

export interface Info {
  hostname: string;
  setupRequired: boolean;
  brand: Brand;
  /** The button for logging in at an OpenID Connect provider; null when there is none. */
  oidc?: { label: string } | null;
}

/** Where an account's password is checked: here, at an LDAP directory, or at an OpenID Connect provider. */
export type AuthSource = "local" | "ldap" | "oidc";

/** An app signed in with OAuth instead of an app password (docs/oauth.md). */
export interface OAuthGrantInfo {
  id: number;
  clientName: string;
  scopes: string[];
  createdAt: number;
  lastUsedAt: number | null;
  lastUsedProtocol: string | null;
  lastUsedIp: string | null;
}

/** What the consent page learns about an app asking to sign in. */
export type OAuthRequest =
  | { redirect: string }
  | {
      /** The name is the app's own claim; nobody checked it. */
      client: { name: string; clientId: string; redirectHost: string };
      scopes: string[];
      /** Allowed before with these scopes, so no question is needed. */
      consented: boolean;
    };

export interface Session {
  account: { id: number; login: string; name: string; role: Role };
  csrfToken: string;
  preferences: Record<string, unknown>;
  /** `installedVersion`: the version this server was first installed with. */
  server: { hostname: string; version: string; installedVersion: string; brand: Brand };
  /** Whether this person has a mailbox in the browser under /mail. */
  webmail: boolean;
  /** What the admin allows on the whole server; the person's own switches are in `preferences`. */
  /** `shipmentLookup`: the admin asks carriers about parcel numbers, so each person may switch it off. */
  features: { shipments: boolean; shipmentLookup?: boolean };
}

export interface Profile {
  login: string;
  name: string;
  role: Role;
  addresses: string[];
  quotaBytes: number;
  usedBytes: number;
  createdAt: number;
}

export type HealthLevel = "ok" | "unknown" | "warning" | "problem";
export type HealthAreaName = "dns" | "certificate" | "gateway" | "delivery" | "antivirus" | "storage" | "security";

export interface HealthFinding {
  code: string;
  level: HealthLevel;
  params?: Record<string, unknown>;
  /** Portal page where it can be fixed. */
  link?: string;
}

export interface HealthArea {
  area: HealthAreaName;
  level: HealthLevel;
  findings: HealthFinding[];
}

export interface Health {
  level: HealthLevel;
  checkedAt: number | null;
  areas: HealthArea[];
}

export interface Overview {
  counts: {
    domains: number;
    accounts: number;
    admins: number;
    disabledAccounts: number;
    aliases: number;
    usedBytes: number;
    queuedMessages: number;
    pendingRecipients: number;
    deferredRecipients: number;
  };
  server: { hostname: string; version: string; uptimeSeconds: number };
}

export type AlertLevel = "info" | "warning" | "problem";

/** Something the admins were told about (docs/admin-alerts.md). */
export interface AdminAlert {
  id: number;
  /** A health area (`dns`, `delivery`, …) or `backup`, `certificate`, `update`. */
  kind: string;
  key: string;
  /** The finding code; the text comes from `health.findings` or `alerts.codes`. */
  code: string;
  level: AlertLevel;
  params: Record<string, unknown> | null;
  link: string | null;
  firstSeen: number;
  lastSeen: number;
  resolvedAt: number | null;
  notifiedAt: number | null;
  notifiedLevel: AlertLevel | null;
  acknowledgedAt: number | null;
  acknowledgedBy: string | null;
}

export interface AlertsView {
  open: AdminAlert[];
  resolved: AdminAlert[];
}

export type StatsRange = "days" | "months";

/** Server → Monitoring → Statistics: per day or month, counters summed, `gauge.*` as last read. */
export interface StatsView {
  range: StatsRange;
  periods: { period: string; values: Record<string, number> }[];
  totals: Record<string, number>;
}

export type PersonStatus = "active" | "invited" | "disabled" | "deleted";

export interface AddressInfo {
  address: string;
  kind: "primary" | "alias";
  createdAt: number;
}

/** Which protocols an account may use at all, whoever holds its password. */
export interface Protocols {
  smtp: boolean;
  imap: boolean;
  jmap: boolean;
  caldav: boolean;
  carddav: boolean;
}

export interface Person {
  login: string;
  name: string;
  role: Role;
  protocols: Protocols;
  /** Where mail goes while this account has no mailbox; empty means it takes none. */
  redirectTo: string;
  /** False for a service with neither IMAP nor JMAP. */
  hasMailbox: boolean;
  /** Whether this person may open their mailbox in the browser. Its own switch, not a protocol. */
  webmail: boolean;
  /** May only send to addresses on this server's domains. */
  internalOnly: boolean;
  status: PersonStatus;
  quotaBytes: number;
  usedBytes: number;
  createdAt: number;
  deletedAt: number | null;
  purgeAt: number | null;
  addresses: AddressInfo[];
  /** The profile picture admins may see (a service's, or a person's not set to "off"); null for the blob. */
  picture?: string | null;
  /** Only in the detail view. */
  security?: PersonSecurity;
  forwarding?: { externalBlocked: boolean; targets: number; external: number };
  aliasLimit?: number;
  /** Domains the person may send as with any address; only in the detail view. */
  sendAsDomains?: string[];
  /** Where the person may make masked addresses; only in the detail view. */
  maskedPolicy?: PersonMaskedPolicy;
  /** Only for a service, which cannot open its own security page. */
  appPasswordList?: AppPasswordInfo[];
  /** A mailbox several people use; stored as a service nobody signs in to. */
  sharedMailbox?: boolean;
  /** The people who use a shared mailbox; only in its detail view. */
  members?: SharedMailboxMember[];
  /** Only in the detail view. */
  oauthGrants?: OAuthGrantInfo[];
  authSource?: AuthSource;
}

/** Someone who uses a shared mailbox, and whether they may send with its address. */
export interface SharedMailboxMember {
  id: number;
  login: string;
  name: string;
  maySend: boolean;
}

/** Who may write to a group: everyone, only its members, or only addresses of its domain. */
export type WhoMaySend = "anyone" | "members" | "domain";

/** An address of a domain that delivers to several people here. */
export interface GroupInfo {
  id: number;
  address: string;
  domain: string;
  name: string;
  whoMaySend: WhoMaySend;
  membersMaySendAs: boolean;
  members: { id: number; login: string; name: string }[];
  createdAt: number;
}

/** An app password the moment it is made: the only time its secret is readable. */
export interface AppPasswordCreated {
  appPassword: AppPasswordInfo;
  secret: string;
}

/** A one-time link to choose a password; `path` is relative to the portal. */
export interface PasswordLinkCreated {
  path: string;
  expiresAt: number;
}

export interface PasswordLinkInfo {
  login: string;
  name: string;
  purpose: "invite" | "reset";
  expiresAt: number;
}

export type CheckStatus = "ok" | "warning" | "missing" | "wrong" | "error";
export type DkimKeyState = "active" | "pending" | "retired";

/** A mail domain, or one that carries masked addresses and nothing else. */
export type DomainKind = "mail" | "masked";

/** Where the users of a mail domain may make masked addresses. */
export type MaskedMode = "off" | "own" | "dedicated" | "both";

/** The masked address policy of a mail domain. */
export interface DomainMaskedPolicy {
  mode: MaskedMode;
  /** Masked-only domains its users may use. */
  maskedDomains: string[];
  /** Where a new one goes when none is named; null picks one by itself. */
  defaultDomain: string | null;
}

/** What an admin set for one account; null parts go by the domain. */
export interface AccountMaskedPolicy {
  mode: MaskedMode | null;
  maskedDomains: string[] | null;
  defaultDomain: string | null;
}

/** What holds for an account in the end. */
export interface EffectiveMaskedPolicy {
  mode: MaskedMode;
  maskedDomains: string[];
  /** Where the account may make masked addresses; empty means nowhere. */
  domains: string[];
  defaultDomain: string | null;
}

export interface PersonMaskedPolicy {
  custom: AccountMaskedPolicy;
  /** The policy of the person's domain; null when it has none. */
  domain: DomainMaskedPolicy | null;
  effective: EffectiveMaskedPolicy;
  /** The masked-only domains a policy can name. */
  choices: string[];
}

/** What keeps a mail domain from becoming masked-only. */
export interface KindBlockers {
  accounts: number;
  aliases: number;
  groups: number;
  forwards: number;
  catchAll: boolean;
  sendAs: number;
}

export interface DomainSummary {
  name: string;
  kind: DomainKind;
  catchAll: string | null;
  createdAt: number;
  people: number;
  aliases: number;
  dns: { status: CheckStatus; checkedAt: number } | null;
}

export type RecordKind =
  | "mx"
  | "spf"
  | "dmarc"
  | "dkim"
  | "tlsrpt"
  | "mtasts"
  | "mtastsHost"
  | "mtastsPolicy"
  | "jmap"
  | "imaps"
  | "submissions"
  | "submission"
  | "caa"
  | "tlsa"
  | "avatars"
  | "bimi";

export interface RecordCheck {
  kind: RecordKind;
  name: string;
  /** HTTPS is the MTA-STS policy file, not a DNS record. */
  recordType: "MX" | "TXT" | "SRV" | "CNAME" | "CAA" | "TLSA" | "HTTPS";
  expected: string;
  found: string[];
  status: CheckStatus;
  note: string | null;
  selector: string | null;
  keyState: DkimKeyState | null;
  /** Recommended; it does not count for the domain's status. */
  optional: boolean;
  /** Published and fine, only not written the way UwUMail would write it. */
  differs: boolean;
}

export interface DomainReport {
  domain: string;
  checkedAt: number;
  source: "authoritative" | "resolver";
  nameservers: string[];
  status: CheckStatus;
  records: RecordCheck[];
}

export interface DkimKeyInfo {
  selector: string;
  algorithm: "rsa-sha256" | "ed25519-sha256";
  state: DkimKeyState;
  createdAt: number;
  retiredAt: number | null;
  dnsName: string;
  dnsValue: string;
}

export interface ForwardAddress {
  address: string;
  domain: string;
  targets: string[];
  note: string;
  createdAt: number;
}

export interface DomainDetail extends Omit<DomainSummary, "dns"> {
  selfServiceAliases?: boolean;
  /** Where the users of a mail domain may make masked addresses; null for a masked-only domain. */
  maskedPolicy: DomainMaskedPolicy | null;
  /** The masked-only domains a policy can name. */
  maskedDomainChoices: string[];
  /** What keeps a mail domain from becoming masked-only; null for a masked-only domain. */
  kindBlockers: KindBlockers | null;
  /** The policies that name a masked-only domain; null for a mail domain. */
  maskedUsedBy: { domains: string[]; accounts: string[] } | null;
  /** Masked addresses people made on this domain that still take mail; they keep it in use. */
  maskedInUse?: number;
  forwards: ForwardAddress[];
  groups?: GroupInfo[];
  keys: DkimKeyInfo[];
  report: DomainReport | null;
  mtaSts: MtaStsView | null;
  setup: { hostname: string; relayHost: string | null; upstreamMx: boolean };
  /** The company signature (docs/signatures.md); missing from older servers. */
  signature?: { mode: "off" | "template" | "footer"; text: string; html: string };
}

export type MtaStsMode = "testing" | "enforce";

export interface MtaStsView {
  mode: MtaStsMode;
  /** The MX names the policy lists. */
  mx: string[];
  changedAt: number;
  policy: string;
  id: string;
}

export interface Reporter {
  organization: string;
  reports: number;
  /** Messages (DMARC) or TLS sessions. */
  count: number;
}

export interface DmarcSource {
  ip: string;
  messages: number;
  passed: number;
  headerFrom: string[];
  /** One of the addresses this server sends from. */
  ours: boolean;
}

export interface ReportPeriod {
  reports: number;
  /** Report mails that did not pass DMARC themselves. */
  unauthenticated: number;
  firstBegin: number | null;
  lastEnd: number | null;
  reporters: Reporter[];
}

export interface ReportsView {
  days: number;
  dmarc: ReportPeriod & { messages: number; passed: number; sources: DmarcSource[] };
  tls: ReportPeriod & {
    successful: number;
    failed: number;
    failures: { resultType: string; policyType: string; mxHost: string; sessions: number }[];
  };
  suggestions: ({ code: "mtaStsEnforce" } | { code: "dmarcStricter"; params: { from: string; to: string } })[];
}

/** One domain in the Reports section: the same numbers as its own page, side by side with the rest. */
export interface DomainReports {
  name: string;
  /** Unlike the single domain's view, the sources here are not marked as ours one by one. */
  dmarc: ReportPeriod & { messages: number; passed: number; sources: Omit<DmarcSource, "ours">[] };
  tls: ReportsView["tls"];
  /** Sources of ours that failed DMARC in the period. */
  ownFailing: number;
  /** False when someone claimed dmarc-reports@ or tls-reports@ as a mailbox or alias. */
  reading: { dmarc: boolean; tls: boolean };
}

/** How dealing with one day's TLS report to another domain went. */
export type SentTlsReportStatus = "sent" | "failed" | "none" | "skipped";

/** A TLS report (RFC 8460) this server sent, or meant to send, to another domain. */
export interface SentTlsReport {
  /** The first second of the (UTC) day it covers. */
  day: number;
  domain: string;
  status: SentTlsReportStatus;
  /** mailto: and https: addresses it went to. */
  destinations: string[];
  error: string;
  successful: number;
  failed: number;
  updatedAt: number;
}

export interface SentTlsReports {
  days: number;
  /** The address reports by mail come from. */
  sender: string;
  reports: SentTlsReport[];
}

export interface ReportsOverview {
  days: number;
  since: number;
  domains: DomainReports[];
}

export type ReportKind = "dmarc" | "tls";

/** One report in a list. `good` and `bad` are messages for DMARC and sessions for TLS. */
export interface ReportEntry {
  id: number;
  organization: string;
  reportId: string;
  beginAt: number;
  endAt: number;
  receivedAt: number;
  /** The report mail itself passed DMARC, so the sender is who they say. */
  authenticated: boolean;
  good: number;
  bad: number;
  about: string | null;
  policy: string | null;
}

/** One line of a DMARC report: what one sending address did, and what was checked. */
export interface DmarcReportRow {
  sourceIp: string;
  messages: number;
  dkimAligned: boolean;
  spfAligned: boolean;
  disposition: string;
  headerFrom: string;
  dkimDomain: string | null;
  dkimSelector: string | null;
  dkimResult: string | null;
  spfDomain: string | null;
  spfResult: string | null;
  overrideReason: string | null;
  envelopeFrom: string | null;
  envelopeTo: string | null;
  ours: boolean;
}

export interface TlsReportFailure {
  policyType: string;
  resultType: string;
  mxHost: string;
  sendingIp: string;
  sessions: number;
  failureCode: string | null;
  receivingIp: string | null;
  helo: string | null;
  detail: string | null;
}

/** The machine the server runs on, as the helper beside the container sees it. */
export interface HostMachine {
  /** "debian" for a machine apt can update, "unknown" for anything else. */
  kind: string;
  name: string;
  updates: number;
  securityUpdates: number;
  /** Updates Ubuntu still holds back (phased updates), by package; not among `updates`. */
  phasedUpdates?: string[];
  rebootRequired: boolean;
  rebootPackages: string[];
  /** A newer version of the system itself. Shown, never installed from here. */
  newRelease?: string | null;
  /** null means the helper could not tell, which is never shown as yes. */
  alone: boolean | null;
  others: string[];
  image: string;
  digest: string;
  composeDir: string;
  checkedAt: number;
  /** The helper's version; 2 and later can start the VPN, 3 and later update UwUMail and themselves. */
  helper?: string;
  verbs?: string[];
  vpn?: HostVpn | null;
}

/** The VPN container beside the server, as the helper sees it. */
export interface HostVpn {
  configured: boolean;
  provider: string;
  type: string;
  /** Docker's word: running, exited, ... or missing. */
  state: string;
  /** healthy, starting, unhealthy or empty. */
  health: string;
  /** Whether it comes along with every `docker compose up -d`. */
  always: boolean;
}

export interface HostView {
  /** Whether a helper is installed at all; without one the portal shows commands to copy. */
  available: boolean;
  machine: HostMachine | null;
  job: { id: string; state: string; error: string; at: number } | null;
  log: string;
  /** Unix time a restart asked for from here is due, while it is still ahead (helper 7). */
  rebootAt?: number | null;
  command: string;
}

/** What the spam filter did with one message. */
export type SpamLogAction = "delivered" | "junk" | "greylist" | "reject" | "dmarc" | "blocked" | "virus" | "settled";

export interface SpamLogEntry {
  id: number;
  at: number;
  smtpId: string;
  messageId: string | null;
  action: SpamLogAction;
  envelopeFrom: string;
  headerFrom: string;
  /** Only kept for mail the filter held back, unless an admin asked for the rest too. */
  subject: string | null;
  clientIp: string;
  helo: string;
  reverseName: string | null;
  size: number;
  score: number | null;
  hits: { rule: string; points: number; detail: string | null }[];
  /** The Authentication-Results line in full. */
  auth: string | null;
  recipients: { address: string; action: string; mailbox: string | null }[];
  /** What someone said later with Spam / Not spam; null means nobody said anything. */
  correctedToJunk: boolean | null;
}

export interface SpamLogView {
  entries: SpamLogEntry[];
  total: number;
  oldest: number | null;
  settings: { enabled: boolean; cleanSubjects: boolean; retentionDays: number };
  maxRows: number;
}

export type ReportDetail =
  | { kind: "dmarc"; report: ReportEntry; rows: DmarcReportRow[] }
  | { kind: "tls"; report: ReportEntry; policy: string | null; failures: TlsReportFailure[] };

export interface AuditRecord {
  id: number;
  at: number;
  actor: string;
  action: string;
  target: string;
  details: Record<string, unknown>;
  ip: string;
}

/** Turns a link path from the API into a full URL for copying. */
export function absoluteUrl(path: string): string {
  return new URL(path, window.location.origin).href;
}

export interface QueueRecipient {
  address: string;
  status: "pending" | "delivered" | "failed";
  attempts: number;
  nextAttemptAt: number;
  lastError: string | null;
}

export interface QueuedMessage {
  id: number;
  /** Empty for notices (bounces) to a sender. */
  from: string;
  size: number;
  createdAt: number;
  expiresAt: number;
  recipients: QueueRecipient[];
}

/** An outgoing mail another server would not take; kept for 30 days. */
export interface RefusedMail {
  id: number;
  /** Unix time. */
  at: number;
  /** The envelope sender; empty for bounces and the server's own mail. */
  from: string;
  to: string;
  /** The other server's answer, or the reason. */
  error: string;
  /** True when it was retried until the message expired, false when it was refused outright. */
  gaveUp: boolean;
  /** A copy was kept, so marking it fixed sends it again; false for bounces and older entries. */
  canResend: boolean;
}

/** What marking a refused mail fixed did: mails queued again, and entries without a copy removed. */
export interface RefusedResend {
  resent: number;
  dropped: number;
  /** Left on the list because the sender is suspended, in the trash or deleted. */
  skipped: number;
}

/** What a log line is about; the live log can be narrowed to some of them. */
export type LogCategory = "login" | "login_failed" | "block" | "mail_in" | "mail_out" | "gateway" | "system";

export interface LogLine {
  seq: number;
  /** Milliseconds since 1970. */
  at: number;
  /** "gateway" for lines the UwUMail Gateway handed over through the tunnel. */
  source: "server" | "gateway";
  level: "error" | "warn" | "info" | "debug" | "trace";
  category: LogCategory;
  target: string;
  message: string;
  fields: [string, string][];
}

export type BlockReason = "not_an_address" | "unknown_login" | "unknown_logins" | "wrong_passwords";

/** An address that may not log in for now. */
export interface Block {
  ip: string;
  reason: BlockReason;
  /** The login that was tried; empty when there is none to name. */
  login: string;
  /** Where it was tried, e.g. "imap"; may be empty. */
  protocol: string;
  /** Unix time. */
  since: number;
  /** Unix time. */
  until: number;
  /** How often this address has been blocked; from the second time on the block lasts 7 days. */
  times: number;
}

export interface BlocksView {
  blocks: Block[];
  /** Addresses, networks and host names (as entered) that are never blocked. */
  exempt: string[];
  /** The host names among them and the addresses they last resolved to; empty before the first lookup. */
  exemptHosts: { host: string; addresses: string[] }[];
}

export type SuspensionReason = "spam" | "rateLimit" | "bounce" | "complaint";

/** An account that may not send to other servers for a while. */
export interface SendingSuspension {
  accountId: number;
  login: string;
  /** Unix time. */
  since: number;
  /** Unix time. */
  until: number;
  reason: SuspensionReason;
}

export interface SendingSuspensions {
  suspensions: SendingSuspension[];
  /** The server's clock, unix time. */
  now: number;
}

/** A feedback report (ARF) sent to abuse@ of a local domain. */
export interface AbuseReport {
  id: number;
  receivedAt: number;
  domain: string;
  reporter: string;
  authenticated: boolean;
  feedbackType: string;
  userAgent?: string | null;
  sourceIp?: string | null;
  originalMessageId?: string | null;
  originalFrom?: string | null;
  originalSubject?: string | null;
  /** The local account the reported mail came from, when known. */
  login?: string | null;
  /** Whether it counted as a strike against that account. */
  counted: boolean;
}

/** How sending the log to Grafana Loki goes. */
export interface LokiStatus {
  enabled: boolean;
  queued: number;
  sent: number;
  dropped: number;
  /** Unix time of the last push Loki took. */
  lastSuccess: number | null;
  error: string | null;
}

export type SettingSource = "default" | "database" | "file";

export interface SettingValue {
  key: string;
  value: unknown;
  set: boolean;
  source: SettingSource;
}

export interface BayesTotals {
  spam: number;
  ham: number;
}

export type UpdateChannel = "stable" | "beta";

export interface UpdateSettings {
  /** Ask GitHub at all. */
  check: boolean;
  channel: UpdateChannel;
  /** Updates are run by hand: do not offer the helper. */
  manual: boolean;
}

/** In the order a run takes them. Restarts are never part of "everything". */
export type UpdateStepKind =
  | "gatewaySystem"
  | "gateway"
  | "hostSystem"
  | "helper"
  | "server"
  | "gatewayReboot"
  | "hostReboot"
  | "gatewayRebootCancel"
  | "hostRebootCancel";

export interface UpdateStep {
  kind: UpdateStepKind;
  state: "pending" | "running" | "done" | "failed" | "skipped";
  error: string;
  /** Why it failed, where there is more to offer than "again": compose, rolledBack, timeout. */
  reason: string;
  log: string;
}

/** One go through the steps; it stops at the first that fails until the admin answers. */
export interface UpdateRun {
  startedAt: number;
  finishedAt: number | null;
  by: string;
  steps: UpdateStep[];
}

/** What runs here, what is newer, and the run that installs it. */
export interface UpdatesView {
  build: { version: string; commit: string | null; release: boolean };
  settings: UpdateSettings;
  info: {
    checkedAt: number | null;
    error: string | null;
    releases: { version: string; name: string; notes: string; publishedAt: string; url: string; prerelease: boolean }[];
    behind: number | null;
    commits: { sha: string; message: string }[];
  };
  image: string;
  /** What to run on the machine the server lives on. */
  helperCommand: string;
  host: HostView;
  /** Only a gateway that is connected. */
  gateway: GatewayView | null;
  /** The gateway version there is to install, when the running one is older. */
  gatewayVersion: string | null;
  /** For a gateway without a helper: what to run on its VPS, once. */
  gatewayCommand: string | null;
  /** What "everything" would do now. */
  plan: UpdateStepKind[];
  /** What can be asked for at all. */
  possible: UpdateStepKind[];
  run: UpdateRun | null;
}

export interface BackupReport {
  snapshot: string;
  uploaded: number;
  total: number;
  removedSnapshots: number;
  removedObjects: number;
  /** Older backups whose list of files could not be read; nothing is tidied up while there are any. */
  unreadable?: string[];
}

export interface BackupsView {
  enabled: boolean;
  /** The hour in UTC the daily backup starts at, and the minute of it. */
  hour: number;
  minute: number;
  retention: { daily: number; weekly: number; monthly: number };
  /** Whether people may search their own mail in the backups. */
  userSearch: boolean;
  encrypted: boolean;
  target: BackupTarget | null;
  status: {
    lastAttemptAt: number | null;
    lastSuccessAt: number | null;
    /** When the run that is going on, or the last one, began and ended. */
    startedAt: number | null;
    finishedAt: number | null;
    lastError: string | null;
    lastReport: BackupReport | null;
  };
  running: boolean;
  restore: RestoreView;
  mailboxRestore: MailboxRestoreView;
}

/** Where backups go. Secrets never come back: only whether one is set. */
export type BackupTarget =
  | {
      kind: "sftp";
      host: string;
      port: number;
      user: string;
      path: string;
      method: "key" | "password";
      publicKey: string | null;
      passwordSet: boolean;
      hostKey: string | null;
    }
  | {
      kind: "s3";
      endpoint: string;
      region: string;
      bucket: string;
      prefix: string;
      accessKey: string;
      secretKeySet: boolean;
      pathStyle: boolean;
    }
  | { kind: "folder"; path: string };

/** A folder of a person in a snapshot, with the names from the top down. */
export interface SnapshotFolder {
  id: number;
  parentId: number | null;
  path: string[];
  role: string | null;
  emails: number;
}

export interface SnapshotPerson {
  login: string;
  name: string;
  emails: number;
  folders: SnapshotFolder[];
}

/** Taking one person's mail out of a snapshot, while the server keeps running. */
export interface MailboxRestoreView {
  /** Empty while no snapshot is open. */
  state: "" | "opening" | "open" | "restoring" | "failed" | string;
  snapshot: string;
  createdAt: number;
  error: string;
  doneBytes: number;
  totalBytes: number;
  people: SnapshotPerson[];
  /** Whose mail is coming back right now, and how far it got. */
  account: string;
  total: number;
  done: number;
  restored: number;
  skipped: number;
  last: {
    account: string;
    into: string;
    folder: string;
    restored: number;
    skipped: number;
    /** Empty when it went well. */
    error: string;
    finishedAt: number;
  } | null;
}

/** Putting a backup back over everything this server has. */
export interface RestoreView {
  /** Whether this server can restore into itself at all. */
  available: boolean;
  /** What is going on in this process right now. */
  fetching: {
    state: "idle" | "fetching" | "ready" | "failed" | string;
    snapshot: string;
    error: string;
    startedAt: number;
    doneBytes: number;
    totalBytes: number;
  };
  /** A snapshot that is here and waiting for the next start to put it in place. */
  staged: {
    snapshot: string;
    hostname: string;
    createdAt: number;
    keepGateway: boolean;
    askedAt: number;
    by: string;
  } | null;
  /** How the restore this server carried out at its last start went. */
  last: {
    snapshot: string;
    hostname: string;
    createdAt: number;
    finishedAt: number;
    /** Empty when it worked. */
    error: string;
    keptGateway: boolean;
  } | null;
}

/** A move from another provider, as My account → Moving shows it. */
export interface MoveJob {
  id: number;
  address: string;
  host: string;
  port: number;
  login: string;
  state: "queued" | "running" | "paused" | "done";
  /** Why it paused: quotaExceeded, loginRefused, unreachable, notPublic, noMailbox, stopped, failed. */
  error: string;
  errorDetail: string;
  foldersDone: number;
  foldersTotal: number;
  messagesDone: number;
  messagesTotal: number;
  /** Left out, all of them; the three counts below apart (moves from before 0.22.2 only have this). */
  messagesSkipped: number;
  /** The folder's mailbox here held them already. */
  messagesKnown: number;
  /** Larger than this server takes. */
  messagesTooLarge: number;
  /** Nested too deep or made of too many parts to be read safely. */
  messagesUnreadable: number;
  bytesDone: number;
  createdAt: number;
  startedAt: number | null;
  finishedAt: number | null;
  lastRunAt: number | null;
}

export interface MovingView {
  jobs: MoveJob[];
  max: number;
  hasMailbox: boolean;
}

/** How many messages a move left out, and why. */
export interface LeftOutCounts {
  messagesSkipped: number;
  messagesKnown: number;
  messagesTooLarge: number;
  messagesUnreadable: number;
}

export type LeftOutReason = "known" | "tooLarge" | "unreadable";

/** One message a move left out. */
export interface LeftOutMessage {
  /** The folder at the old provider. */
  folder: string;
  uid: number;
  reason: LeftOutReason;
  /** Empty when the headers could not be read. */
  from: string;
  subject: string;
  date: number | null;
  size: number;
  recordedAt: number;
}

/** The list of what a move left out (`…/skipped`): the first `max` of them. */
export interface LeftOutView {
  messages: LeftOutMessage[];
  max: number;
  /** The largest message this server takes, in bytes (0: no limit of its own). */
  maxSize: number;
}

/** A move the admin runs: a whole domain or one mailbox from another server (docs/moving.md). */
export type MoveKind = "domain" | "mailbox";
export type MoveState = "active" | "paused" | "finishing" | "done";
export type MoveMailboxState = "queued" | "running" | "paused" | "synced" | "done";
export type DavMode = "auto" | "nextcloud" | "sogo" | "icloud" | "gmx" | "webde" | "custom" | "none";

export interface MoveSummary {
  mailboxes: number;
  queued: number;
  running: number;
  paused: number;
  synced: number;
  done: number;
  messagesDone: number;
  messagesTotal: number;
  messagesSkipped: number;
  messagesKnown: number;
  messagesTooLarge: number;
  messagesUnreadable: number;
  bytesDone: number;
  contactsDone: number;
  eventsDone: number;
}

export interface MoveInfo {
  id: number;
  kind: MoveKind;
  domain: string;
  imapHost: string;
  imapPort: number;
  davMode: DavMode;
  davHost: string;
  davUrl: string;
  contacts: boolean;
  calendars: boolean;
  parallel: number;
  syncMinutes: number;
  state: MoveState;
  createdAt: number;
  finishRequestedAt: number | null;
  finishedAt: number | null;
  summary: MoveSummary;
}

export interface MoveMailboxInfo {
  id: number;
  moveId: number;
  accountId: number;
  /** The mailbox here. */
  address: string;
  displayName: string;
  quotaBytes: number;
  usedBytes: number;
  oldAddress: string;
  login: string;
  imapHost: string;
  imapPort: number;
  davUrl: string;
  createdAccount: boolean;
  /** Whether the password of the old mailbox is still kept (until the move is finished). */
  hasPassword: boolean;
  /** Whether the person here chose a password already; then no link is needed. */
  hasPortalPassword: boolean;
  aliases: string[];
  state: MoveMailboxState;
  finalRound: boolean;
  error: string;
  errorDetail: string;
  foldersDone: number;
  foldersTotal: number;
  messagesDone: number;
  messagesTotal: number;
  messagesSkipped: number;
  messagesKnown: number;
  messagesTooLarge: number;
  messagesUnreadable: number;
  bytesDone: number;
  /** What the old mailbox holds, when its server said. */
  sourceBytes: number | null;
  contactsDone: number;
  eventsDone: number;
  davError: string;
  rounds: number;
  createdAt: number;
  lastRunAt: number | null;
  lastSyncedAt: number | null;
  nextSyncAt: number | null;
  finishedAt: number | null;
}

export interface MoveLimits {
  maxMailboxes: number;
  maxParallel: number;
  defaultParallel: number;
  minSyncMinutes: number;
  maxSyncMinutes: number;
  defaultSyncMinutes: number;
  maxUploadBytes: number;
}

export interface MovesView {
  moves: MoveInfo[];
  limits: MoveLimits;
}

export interface MoveDetail {
  move: MoveInfo;
  mailboxes: MoveMailboxInfo[];
  limits: MoveLimits;
  hostname: string;
}

/** One person of a move as the table and the API have them. */
export interface MoveRow {
  oldAddress: string;
  login: string;
  password: string;
  name: string;
  target: string;
  quotaBytes: number | null;
  aliases: string[];
  imapHost: string;
  imapPort: number | null;
  davUrl: string;
}

export interface MoveRowProblem {
  /** The row's place in the list, from 0. */
  row: number;
  field: string;
  code: string;
}

export interface MovePlan {
  domainExists: boolean;
  rows: { row: number; target: string; exists: boolean; hasPassword: boolean }[];
  problems: MoveRowProblem[];
}

export interface MoveCsvRow {
  line: number;
  oldAddress: string;
  login: string;
  password: string;
  name: string;
  target: string;
  quotaBytes: number | null;
  aliases: string[];
}

export interface MoveCsvRead {
  rows: MoveCsvRow[];
  problems: { line: number; field: string; code: string }[];
  delimiter: string;
  header: boolean;
}

export interface MoveDiscovery {
  imap: { host: string; port: number; source: string } | null;
  davMode: DavMode;
  domainHere: boolean;
}

export interface MoveLink {
  mailboxId: number;
  address: string;
  name: string;
  oldAddress: string;
  path: string;
  expiresAt: number;
}

export interface MoveLinks {
  links: MoveLink[];
  skipped: { mailboxId: number; address: string; reason: "hasPassword" | "disabled" | "directory" }[];
  hostname: string;
}

export interface MoveMxCheck {
  check: { status: CheckStatus; found: string[]; expected: string; note: string | null };
  hostname: string;
}

export interface BackupSnapshot {
  name: string;
  createdAt: number;
  mails: number;
  size: number;
  uploaded: number;
  version: string;
}

export interface SpamLimits {
  junk: number | null;
  reject: number | null;
}

export interface SpamLimitsView {
  own: SpamLimits;
  server: { junk: number; reject: number | null };
  min: number;
  max: number;
}

export interface AccountSpamView {
  limits: SpamLimitsView;
  bayes: { enabled: boolean; minimum: number; own: BayesTotals; server: BayesTotals };
}

/**
 * One message greylisting is holding back. Who wrote and what about, and nothing else — the body
 * stays on the server until someone delivers it to their own mailbox.
 */
export interface GreylistHold {
  id: number;
  at: number;
  address: string;
  envelopeFrom: string;
  headerFrom: string;
  subject: string | null;
  clientIp: string;
  score: number | null;
  size: number;
  /** When it is given up on, if nobody decided and the sender never returns. */
  expiresAt: number;
  /** How often the sender tried so far; retries of one message are one entry. */
  attempts: number;
  /** When the sender last tried. */
  lastAt: number;
}

export interface GreylistView {
  /** Whether the server keeps greylisted mail at all. */
  enabled: boolean;
  waiting: GreylistHold[];
  /** How many are waiting in total, which the list itself may cut short. */
  count: number;
}

/**
 * What someone can do with a waiting message. Each one is about that message alone; letting a
 * sender through for good is a sender list entry and belongs on its own page.
 */
export type GreylistDecision = "deliver" | "discard" | "discard-spam";

/** What became of fetched mail, next to what its provider had thought of it. */
export interface FetchedVerdicts {
  since: number;
  total: number;
  agreedJunk: number;
  weLetThrough: number;
  weCaught: number;
  agreedClean: number;
}

export interface AdminSpamView {
  bayes: { enabled: boolean; minimum: number; server: BayesTotals; queued: number };
  /** Missing when no mailbox is fetched at all. */
  fetched: FetchedVerdicts | null;
  fetchedDays: number;
}

/** What clamd says about itself. */
export interface AntivirusStatus {
  version: string;
  signatures: number | null;
  /** When the signature database was built, in unix seconds. */
  signaturesAt: number | null;
}

export interface AntivirusView {
  enabled: boolean;
  address: string;
  maxSize: number;
  status: AntivirusStatus | null;
  /// The scanner has not fetched new signatures for days.
  signaturesOld: boolean;
  /** Why the scanner could not be asked, when it could not. */
  error: string | null;
  /** How many days the count covers. */
  days: number;
  found: number;
}

export interface AntivirusTest {
  /** What the scanner called the test file; missing means it did not recognise it. */
  found: string | null;
  error: string | null;
}

/** How a mail's remote pictures leave the server, counted since it started. */
export interface EgressView {
  /** The proxy without its login, e.g. `http://gluetun:8888`; null when pictures leave straight. */
  proxy: string | null;
  fallback: "block" | "direct";
  fetched: number;
  failed: number;
  proxyFailures: number;
  /** Of those, how many went out directly instead. */
  fallbacks: number;
  /** In unix seconds. */
  lastProxyFailure: { at: number; error: string } | null;
  /** Which kinds of request take the proxy while one is set. */
  routes?: {
    pictures: boolean;
    updates: boolean;
    fetch: boolean;
    assist: boolean;
    parcels: boolean;
  };
}

export type VpnKind = "wireguard" | "openvpn";

export interface VpnProvider {
  id: string;
  name: string;
  wireguard: boolean;
  openvpn: boolean;
  /** WireGuard needs the address the provider gave the key. */
  needsAddresses: boolean;
}

/** The VPN's settings; secrets are always empty here, `VpnView.secrets` says which are set. */
export interface VpnConfig {
  provider: string;
  kind: VpnKind;
  countries: string;
  regions: string;
  cities: string;
  hostnames: string;
  wireguardPrivateKey: string;
  wireguardPresharedKey: string;
  wireguardAddresses: string;
  wireguardPublicKey: string;
  wireguardEndpointIp: string;
  wireguardEndpointPort: number | null;
  openvpnUser: string;
  openvpnPassword: string;
  openvpnConfig: string;
}

/** A change to the VPN; a secret left out stays, an empty one is removed. */
export type VpnChange = Omit<
  VpnConfig,
  "wireguardPrivateKey" | "wireguardPresharedKey" | "openvpnPassword" | "openvpnConfig"
> & {
  wireguardPrivateKey?: string;
  wireguardPresharedKey?: string;
  openvpnPassword?: string;
  openvpnConfig?: string;
};

export interface VpnView {
  config: VpnConfig;
  secrets: {
    wireguardPrivateKey: boolean;
    wireguardPresharedKey: boolean;
    openvpnPassword: boolean;
    openvpnConfig: boolean;
  };
  /** Whether a VPN was saved at all. */
  saved: boolean;
  /** What is still missing to connect; null when complete. */
  complete: string | null;
  providers: VpnProvider[];
  helper: {
    available: boolean;
    canVpn: boolean;
    /** Whether the helper takes the VPN out entirely; an older one only stops it. */
    canRemove: boolean;
    /** Whether the helper brings itself up to date from the portal. */
    canUpdate: boolean;
    version: string | null;
    vpn: HostVpn | null;
  };
  job: { id: string; state: string; error: string; at: number } | null;
  log: string;
  proxy: { current: string | null; gluetun: string; locked: boolean };
}

export interface VpnFiles {
  envFile: string;
  ovpn: string | null;
}

export interface EgressTest {
  proxied: boolean;
  /** The address senders see; null when the test failed. */
  address: string | null;
  error: string | null;
}

export type SenderListName = "allow" | "block";
export type SenderKind = "ip" | "host" | "address" | "domain" | "pattern";

export interface SenderListEntry {
  id: number;
  list: SenderListName;
  kind: SenderKind;
  value: string;
  note: string;
  /** The domain of a domain-wide entry; null for the whole server and for one's own. */
  domain: string | null;
  createdAt: number;
  createdBy: string;
}

export interface SendersView {
  entries: SenderListEntry[];
  limit: number;
  /** Admins only: the domains an entry can be for. */
  domains?: string[];
}

/** The spam filter's rules: senders and word list entries as one table. */
export type RuleType = "sender" | "word";
export type RuleListName = "allow" | "block" | "points";
export type RuleKind = SenderKind | "word" | "regex";
export type RuleState = "temporary" | "unused" | "stale";
export type RuleSort = "value" | "created" | "hits" | "lastHit" | "expires";

export type RuleScope =
  { type: "server" } | { type: "domain"; id: number; name: string } | { type: "account"; id: number; name: string };

export interface Rule {
  type: RuleType;
  id: number;
  list: RuleListName;
  kind: RuleKind;
  value: string;
  note: string;
  /** Words only; null for the default. */
  points: number | null;
  scope: RuleScope;
  expiresAt: number | null;
  hits: number;
  lastHitAt: number | null;
  createdAt: number;
  createdBy: string;
}

export interface RulesView {
  rules: Rule[];
  total: number;
  lists: Partial<Record<RuleListName, number>>;
  kinds: Partial<Record<RuleKind, number>>;
  page: number;
  perPage: number;
  pageSizes: number[];
  defaultPoints: number;
  maxPoints: number;
  /** What the rule check found about the rules on this page. */
  findings: RuleFinding[];
  /** Rules with a finding, matching the other filters. */
  hinted: number;
}

/**
 * What the rule check found about a rule: inside another with the same effect (redundant), overridden
 * by a server or domain block (ineffective), overlapping an opposite rule (conflict) or listed twice.
 */
export interface RuleFinding {
  kind: "redundant" | "ineffective" | "conflict" | "duplicate";
  type: RuleType;
  /** 0 for a rule not saved yet. */
  id: number;
  /** For people, a server or domain rule shows only its value and scope. */
  other: { type: RuleType; id?: number; list?: RuleListName; kind?: RuleKind; value: string; scope: RuleScope };
  /** Ineffective: whether the block covers the whole rule. */
  full?: boolean;
  /** Conflict: whether this rule wins where the two overlap. */
  wins?: boolean;
}

export interface RuleFindings {
  findings: RuleFinding[];
  rules: Rule[];
}

export interface RuleCheck {
  findings: RuleFinding[];
  kind: RuleKind;
  value: string;
}

export interface RuleScopeCount {
  /** server, domain:<name> or account:<login>. */
  key: string;
  scope: RuleScope;
  count: number;
}

export interface NewRule {
  type: RuleType;
  list?: "allow" | "block";
  kind?: SenderKind;
  value: string;
  note?: string;
  points?: number | null;
  scope?: string;
  expiresAt?: number | null;
}

export interface RuleChange {
  value?: string;
  list?: "allow" | "block";
  kind?: SenderKind;
  note?: string;
  points?: number | null;
  expiresAt?: number | null;
  scope?: string;
}

export interface RulesReport {
  changed: number;
  skipped: { line: string; reason: string }[];
  skippedCount: number;
}

export interface RulesImport {
  added: number;
  duplicates: number;
  refused: { line: string; reason: string }[];
  refusedCount: number;
}

export interface NewSender {
  list: SenderListName;
  value: string;
  kind?: SenderKind;
  note?: string;
  domain?: string;
}

export interface WordEntry {
  id: number;
  pattern: string;
  points: number | null;
  note: string;
  domain: string | null;
  createdAt: number;
  createdBy: string;
}

export interface WordSource {
  id: number;
  url: string;
  subjectOnly: boolean;
  points: number | null;
  domain: string | null;
  fetchedAt: number | null;
  error: string | null;
  entries: number;
  createdAt: number;
  createdBy: string;
}

export interface WordsView {
  entries: WordEntry[];
  sources: WordSource[];
  limit: number;
  sourceLimit: number;
  defaultPoints: number;
  maxPoints: number;
  /** Admins only: the domains an entry can be for. */
  domains?: string[];
}

export interface WordImport {
  added: number;
  duplicates: number;
  refused: { line: string; reason: string }[];
  refusedCount: number;
}

export interface FeedStatus {
  key: string;
  source: string;
  page: string;
  needsKey: boolean;
  /** Switched on, but only fetched once the honeypot has a decoy or bait. */
  waitsForTrap: boolean;
  intervalSecs: number;
  active: boolean;
  fetchedAt: number | null;
  changedAt: number | null;
  error: string | null;
  entries: number;
}

export interface FeedsView {
  feeds: FeedStatus[];
  abuseChKeySet: boolean;
  /** Only after fetching one now: why it failed. */
  error?: string | null;
}

export interface LearnedFromFolders {
  spam: number;
  ham: number;
  people?: number;
}

export interface SettingsView {
  settings: SettingValue[];
  configFile: string | null;
  /** Runtime, not a setting: with a gateway paired, mail leaves through it whatever the route says. */
  gateway: { paired: boolean };
}

/** The first login step when the account has a second factor: no session yet. */
export interface SecondFactorChallenge {
  token: string;
  totp: boolean;
  passkey: boolean;
  recoveryCodes: boolean;
}

export type LoginResult = Session | { secondFactor: SecondFactorChallenge };

export const needsSecondFactor = (result: LoginResult): result is { secondFactor: SecondFactorChallenge } =>
  "secondFactor" in result;

export type AppScope = "mail" | "smtp" | "dav";

export interface AppPasswordInfo {
  id: number;
  name: string;
  scopes: AppScope[];
  createdAt: number;
  expiresAt: number | null;
  lastUsedAt: number | null;
  lastUsedProtocol: string | null;
  lastUsedIp: string | null;
}

export interface PasskeyInfo {
  id: number;
  name: string;
  createdAt: number;
  lastUsedAt: number | null;
}

export interface WebSessionInfo {
  id: string;
  createdAt: number;
  lastSeenAt: number;
  ip: string;
  userAgent: string;
  current: boolean;
}

export interface SecurityEventInfo {
  id: number;
  at: number;
  kind: string;
  actor: string;
  ip: string;
  details: Record<string, unknown>;
}

export interface SecurityView {
  totp: boolean;
  passkeys: PasskeyInfo[];
  recoveryCodesLeft: number;
  secondFactor: boolean;
  appsNeedAppPassword: boolean;
  /** The uses an app password of this account can have; a switched-off protocol is not in here. */
  appPasswordScopes: AppScope[];
  appPasswordsRequired: boolean;
  appPasswords: AppPasswordInfo[];
  sessions: WebSessionInfo[];
  events: SecurityEventInfo[];
  oauthGrants: OAuthGrantInfo[];
  authSource: AuthSource;
  /** False for someone who only ever signs in at an OpenID Connect provider. */
  hasPassword: boolean;
}

export interface TotpSetup {
  secret: string;
  uri: string;
  qr: { size: number; modules: string } | null;
}

export interface PersonSecurity {
  secondFactor: boolean;
  totp: boolean;
  passkeys: number;
  appPasswords: number;
  appPasswordsRequired: boolean;
}

export interface ForwardTargetInfo {
  id: number;
  address: string;
  local: boolean;
  createdAt: number;
  confirmedAt: number | null;
}

export interface ForwardingView {
  keepCopy: boolean;
  externalAllowed: boolean;
  targets: ForwardTargetInfo[];
  maxTargets: number;
}

/** A sending address with its signatures, as JMAP's Identity has them. */
export interface IdentityInfo {
  id: number;
  name: string;
  email: string;
  textSignature: string;
  htmlSignature: string;
}

export interface VacationView {
  isEnabled: boolean;
  fromDate: number | null;
  toDate: number | null;
  subject: string | null;
  textBody: string | null;
}

/** A mailbox at another provider that this server empties into ours. */
export interface FetchAccountInfo {
  id: number;
  accountId: number;
  address: string;
  host: string;
  port: number;
  security: "tls" | "starttls";
  username: string;
  afterFetch: "markRead" | "delete";
  fetchJunk: boolean;
  intervalSecs: number;
  enabled: boolean;
  authServId: string;
  /** Where the provider takes outgoing mail, for answering from this address. */
  smtpHost: string;
  smtpPort: number;
  smtpSecurity: "starttls" | "tls";
  sendEnabled: boolean;
  /** The address showed it is the account's (a proof code mailed to it was fetched); until then it cannot be sent from. */
  senderVerified: boolean;
  createdAt: number;
  lastRunAt: number | null;
  lastOkAt: number | null;
  lastError: string;
  lastFetched: number;
  totalFetched: number;
  /** When the mail that was already there was asked for, while it is still being brought over. */
  backlogAt: number | null;
  /** A password, or a sign-in at Microsoft or Google (OAuth, sent as XOAUTH2). */
  auth: FetchAuth;
  /** The provider ended the sign-in: nothing is fetched or sent until the person signs in again. */
  loginExpired: boolean;
  /** Microsoft takes no password for this mailbox any more ("Basic authentication is disabled"). */
  passwordRefused: boolean;
  /** Where a mailbox that logs in with a password could sign in instead; null when nowhere. */
  signIn?: SignInProvider | null;
}

export type SignInProvider = "microsoft" | "google";
export type FetchAuth = "password" | SignInProvider;

/** What Microsoft's device authorization handed out, for the person to type at Microsoft's page. */
export interface DeviceSignIn {
  flowId: string;
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
}

/** A started sign-in: a code to type (Microsoft) or a page to go to (Google). */
export type StartedSignIn =
  { provider: "microsoft"; device: DeviceSignIn } | { provider: "google"; flowId: string; url: string };

/** How a sign-in is doing. `ready` has been proven with a real login and can be saved. */
export type SignInStatus =
  | { status: "pending"; retryIn: number }
  | { status: "failed"; error: string }
  | {
      status: "ready";
      provider: SignInProvider;
      address: string;
      switchId: number | null;
      settings: DiscoveredSettings | null;
    };

/** One server of a provider, as the server worked it out and then proved by logging in. */
export interface DiscoveredServer {
  host: string;
  port: number;
  security: "tls" | "starttls";
  /** Whether the provider takes the whole address as the login or only the part before the @. */
  login: "wholeAddress" | "localPart";
}

/** What the server found out about a provider from an address and a password. */
export interface DiscoveredSettings {
  imap: DiscoveredServer;
  /** Missing when the provider has no outgoing server, or when it refused this login. */
  smtp: DiscoveredServer | null;
  source: "domain" | "provider" | "database" | "guessed" | "signIn";
}

export interface FetchView {
  accounts: FetchAccountInfo[];
  /** Which providers this server can sign in at, and Google's way back for the admin's client. */
  signIn?: { microsoft: boolean; google: boolean; redirectUri: string };
  max: number;
  defaultPort: number;
  defaultIntervalSecs: number;
  minIntervalSecs: number;
  maxIntervalSecs: number;
}

export interface ForwardLinkInfo {
  address: string;
  from: string;
  name?: string;
}

export interface OwnAddressesView {
  addresses: { address: string; kind: "primary" | "alias"; own: boolean; createdAt: number }[];
  domains: string[];
  limit: number;
  used: number;
  released: { address: string; releasedAt: number; reservedUntil: number }[];
  /** Groups one belongs to, and whether one may send with their address. */
  groups?: { address: string; name: string; maySendAs: boolean }[];
  /** Shared mailboxes one uses. */
  sharedMailboxes?: { id: number; address: string; name: string; maySend: boolean }[];
}

export type MaskedState = "pending" | "enabled" | "disabled" | "deleted";

/** A random address for one website (Fastmail's MaskedEmail). */
export interface MaskedAddress {
  id: number;
  email: string;
  state: MaskedState;
  forDomain: string;
  description: string;
  url: string | null;
  emailPrefix: string | null;
  createdBy: string;
  createdAt: number;
  lastMessageAt: number | null;
}

export interface MaskedAddressesView {
  addresses: MaskedAddress[];
  /** Domains one may make masked addresses on; empty means none can be made. */
  domains: string[];
  /** The one preselected; null when there are none. */
  defaultDomain: string | null;
}

/** What someone shared with others may do: see, see and change, or everything but deleting. */
export type ShareRights = "read" | "write" | "all";

export interface OwnCollection {
  id: number;
  kind: "calendar" | "addressbook";
  name: string;
  color: string | null;
  entries: number;
  shares: { accountId: number; address: string; name: string; rights: ShareRights }[];
  isDefault: boolean;
  /** Set for a calendar the server makes from the settings (docs/holidays.md): read-only everywhere. */
  builtin: "holidays" | "weeks" | null;
  /** Set for a calendar filled from a subscribed feed: read-only everywhere. */
  subscription: CalendarSubscription | null;
}

/** A subscribed calendar feed. Its address stays on the server; `source` is only its host. */
export interface CalendarSubscription {
  id: number;
  collectionId: number;
  source: string;
  intervalSecs: number;
  keepAlarms: boolean;
  enabled: boolean;
  nextRunAt: number;
  lastRunAt: number | null;
  lastOkAt: number | null;
  /** A code like `feedNotFound`, empty when the last run went well. */
  lastError: string;
  failures: number;
  entries: number;
  createdAt: number;
}

export interface ImportProblem {
  item: string;
  reason: string;
}

/** What an import did: numbers and the entries it left out, with why. */
export interface ImportReport {
  total: number;
  created: number;
  updated: number;
  unchanged: number;
  skipped: number;
  problems: ImportProblem[];
  truncated: boolean;
}

export interface MirrorReport {
  created: number;
  updated: number;
  deleted: number;
  unchanged: number;
  problems: ImportProblem[];
  entries: number;
}

export interface ImportedCollection {
  id: number;
  kind: "calendar" | "addressbook";
  name: string;
}

export interface ImportResult extends CalendarsView {
  report: ImportReport;
  collection: ImportedCollection;
}

export interface SubscribeResult extends CalendarsView {
  report: MirrorReport;
  collection: ImportedCollection;
}

/** One calendar or address book moved over from another provider, or why it was not. */
export interface RemoteImportItem {
  kind: "calendar" | "addressbook";
  name: string;
  collection?: ImportedCollection;
  report?: ImportReport;
  error?: string;
}

export interface RemoteImportResult extends CalendarsView {
  provider: string | null;
  results: RemoteImportItem[];
}

export interface SharedCollection {
  id: number;
  kind: "calendar" | "addressbook";
  name: string;
  color: string | null;
  owner: string;
  ownerName: string;
  rights: ShareRights;
}

export interface CalendarsView {
  calendars: boolean;
  contacts: boolean;
  own: OwnCollection[];
  shared: SharedCollection[];
  /** The settings behind the built-in calendars; `holidays` null is off. */
  builtin: { holidays: HolidaySetting | null; weekNumbers: boolean };
  limits: { uploadBytes: number; subscriptions: number; minIntervalSecs: number };
}

export interface HolidaySetting {
  country: string;
  region: string | null;
}

/** `GET /api/account/calendars/catalog`: what the holiday calendar knows and feeds to subscribe to. */
export interface CalendarCatalog {
  countries: { code: string; names: { de: string; en: string } }[];
  regions: { code: string; name: string }[];
  subscriptions: { id: string; name: string; region: string | null; url: string; license: string; checked: string }[];
}

export interface StorageView {
  usedBytes: number;
  quotaBytes: number;
  mailboxes: {
    id: number;
    name: string;
    role: "inbox" | "drafts" | "sent" | "archive" | "junk" | "trash" | null;
    emails: number;
    sizeBytes: number;
  }[];
}

/** How much someone may do with a shared folder. */
export type ShareLevel = "read" | "write" | "all";

/** "Shared folders" in My account. */
export interface SharingView {
  folders: {
    id: number;
    /** Like `Projects/UwUMail`. */
    path: string;
    role: StorageView["mailboxes"][number]["role"];
    shares: { login: string; name: string; level: ShareLevel; rights: string }[];
  }[];
  sharedWithMe: {
    owner: string;
    ownerName: string;
    id: number;
    path: string;
    role: StorageView["mailboxes"][number]["role"];
    level: ShareLevel;
    rights: string;
  }[];
  /** Everyone on the server one may share with. */
  people: { login: string; name: string }[];
}

/** The setup assistant before the first admin exists. */
export interface SetupStatus {
  open: boolean;
  hostname: string;
  /** Domains added on the command line, only while setup is open. */
  domains: string[];
}

export type ProbeStage = "dns" | "connect" | "tls" | "login";

/** How mail leaves: straight to other servers, through a relay, or straight but from the UwUMail Gateway. */
export type DeliveryRoute = "direct" | "relay" | "gateway";

export interface ProbeReport {
  at: number;
  route: DeliveryRoute;
  target: string;
  ok: boolean;
  stage: ProbeStage | null;
  error: string | null;
}

export interface Listing {
  list: string;
  status: "clean" | "listed" | "unknown";
  answer: string | null;
}

export interface AddressReport {
  ip: string;
  private: boolean;
  ptr: string[];
  ptrConfirmed: boolean;
  ptrIsHostname: boolean;
  listings: Listing[];
}

export interface InboundReport {
  ip: string;
  reachable: boolean;
  ours: boolean;
  greeting: string | null;
  error: string | null;
}

export interface ServerCheck {
  checkedAt: number;
  hostname: string;
  addresses: AddressReport[];
  route: DeliveryRoute;
  relayHost: string | null;
  relayAddresses: AddressReport[];
  outbound: ProbeReport;
  inbound: InboundReport[];
  upstream: boolean;
  blocklistsChecked: boolean;
}

/** A network whose operator blocks or restricts outgoing port 25. */
export interface ReachabilityProvider {
  key: "hetzner" | "strato" | "ionos";
  advice: "avoid" | "askSupport";
  source: string;
}

export interface PublicAddress {
  ip: string;
  ptr: string[];
  genericPtr: boolean;
  /** Spamhaus PBL: a home or dynamic connection. */
  homeConnection: boolean;
  listed: boolean;
  spamhausUnknown: boolean;
  asn: number | null;
  network: string | null;
  provider: ReachabilityProvider | null;
}

export interface Reachability {
  checkedAt: number;
  addresses: PublicAddress[];
  outbound: ProbeReport;
  inbound: InboundReport | null;
  throughGateway: boolean;
  recommendation: "direct" | "gateway" | "unknown";
  reasons: string[];
}

export type GatewayState = "none" | "connecting" | "connected" | "refused";

export interface GatewayView {
  state: GatewayState;
  tunnel: string[];
  fingerprint: string | null;
  /** Where the host name has to point. */
  addresses: string[];
  services: string[];
  outboundPorts: number[];
  software: string | null;
  connectedSince: number | null;
  downSince: number | null;
  error: string | null;
  refusal: "notPaired" | "wrongToken" | "otherServer" | "version" | null;
  fromConfig: boolean;
  /** The machine the gateway runs on. Missing while the tunnel is down. */
  machine: GatewayMachine | null;
  /** Whether the portal can ask this gateway's machine for things, or only show the commands. */
  canInstall: boolean;
  /** The gateway version there is to install, when the running one is not the newest. */
  softwareVersion: string | null;
}

export interface GatewayMachine {
  system: GatewaySystem | null;
  protection: GatewayProtection | null;
  /** Addresses the gateway keeps out of every ban list, this server's among them. */
  trusted: string[];
  checkedAt: number;
  /** What the portal last asked this machine for, while there is something. */
  job: GatewayJob | null;
  /** Unix time a restart asked for from here is due, while it is still ahead. */
  rebootAt?: number | null;
}

export interface GatewayJob {
  id: string;
  state: "running" | "done" | "failed" | "refused" | string;
  error: string;
  at: number;
  log: string;
}

export interface GatewaySystem {
  /** As the machine calls itself, for example `Ubuntu 26.04.1 LTS`. */
  name: string;
  updates: number;
  securityUpdates: number;
  /** Updates Ubuntu still holds back (phased updates), by package; not among `updates`. */
  phasedUpdates?: string[];
  rebootRequired: boolean;
  /** Whether security updates install themselves. */
  automaticSecurity: boolean;
  newRelease: string | null;
  /** What to run on the gateway to install them. */
  command: string;
}

export interface GatewayProtection {
  /** The firewall in use, for example `ufw`; empty when none was found. */
  firewall: string;
  firewallActive: boolean;
  fail2ban: boolean;
  banned: number;
  jails: string[];
  /** Of those bans, the ones this server asked for. */
  fromServer: number;
}

export interface TestMailSent {
  messageId: string;
  external: string | null;
}

export interface TestMailStatus {
  arrived: boolean;
  replyFrom: string | null;
}

/** What pointing one host name at the gateway would change about its A or AAAA records. */
export interface GatewayHostChange {
  name: string;
  recordType: "A" | "AAAA";
  current: string[];
  wanted: string[];
  proxied: boolean;
  /** "replace" means some addresses point elsewhere and only go when confirmed. */
  action: "none" | "create" | "update" | "replace" | "skip";
  note: "noZone" | "cname" | null;
}

export interface GatewayCloudflareAnswer {
  plan: GatewayHostChange[];
  results?: CloudflareResult[];
}

export interface CloudflareResult {
  name: string;
  recordType: "MX" | "TXT" | "SRV" | "CNAME" | "CAA" | "A" | "AAAA";
  /** "requoted" means the value was right and only its quoting was put in order. */
  outcome: "created" | "updated" | "requoted" | "skipped" | "failed";
  error: string | null;
}

/** Who sees a profile picture: nobody, people of this server, or everyone (docs/profile-pictures.md). */
export type PictureVisibility = "off" | "server" | "public";

/** A stored picture; `url` changes whenever the picture does. */
export interface PictureFile {
  url: string;
  type: string;
  size: number;
  updatedAt: number;
}

/** One's own picture, or that of a service, shared mailbox or group. */
export interface PictureState {
  picture: PictureFile | null;
  visibility: PictureVisibility;
  /** Only for one's own account: the Face header on outgoing mail. */
  sendFace?: boolean;
  /** Whether the server and the domain allow public pictures. */
  mayBePublic: boolean;
}

/** A domain's logo and whether its addresses may have public pictures. */
export interface DomainLogoState {
  picture: PictureFile | null;
  publicPictures: boolean;
  serverAllowsPublic: boolean;
}

/** How one of Microsoft's rules for senders is met. */
export type MsStatus = "ok" | "warning" | "problem" | "unknown";

/** Microsoft (Outlook.com, Hotmail, Live) refusing or slowing down mail from this server. */
export interface MicrosoftIssue {
  id: number;
  /** Whom Microsoft refuses: a sending IP address, or a sender domain. */
  scope: "ip" | "domain";
  /** The IP address or the domain; empty when unknown. */
  subject: string;
  kind: "blocked" | "throttled" | "authentication";
  /** What it means. */
  group: "blockList" | "banned" | "ipRefused" | "throttled" | "authentication" | "dmarc";
  /** Microsoft's code, e.g. "S3150" or "4.7.650". */
  code: string;
  /** The last sending IP address seen; empty when unknown. */
  ip: string;
  /** The last sender domain seen; empty when unknown. */
  domain: string;
  /** Microsoft's last reply as it came. */
  reply: string;
  firstSeen: number;
  lastSeen: number;
  count: number;
  /** Null while open. */
  resolvedAt: number | null;
  /** "auto" after a day of deliveries to Microsoft without a new refusal, or the admin's login. */
  resolvedBy: string | null;
}

export interface MicrosoftIssues {
  /** Open ones first, newest first; then those resolved in the last 30 days. */
  issues: MicrosoftIssue[];
  delistUrl: string;
  sndsUrl: string;
  /** Recipients at Microsoft that are held back and retried. */
  heldCount: number;
}

export interface MicrosoftAddress {
  ip: string;
  private: boolean;
  ptr: string[];
  /** The PTR name resolves back to the address (FCrDNS). */
  ptrConfirmed: boolean;
  /** The PTR name is the server's host name. */
  ptrIsHostname: boolean;
}

export interface MicrosoftDomainCheck {
  domain: string;
  /** Null while the domain's DNS has not been checked. */
  checkedAt: number | null;
  spf: MsStatus;
  dkim: MsStatus;
  dmarc: MsStatus;
  dmarcPolicy: "none" | "quarantine" | "reject" | null;
  dmarcPct: number | null;
  /** SPF or DKIM passes aligned with the From domain. */
  aligned: MsStatus;
}

/** Microsoft's rules for senders, checked for this server. */
export interface MicrosoftChecklist {
  checkedAt: number;
  hostname: string;
  route: "direct" | "relay" | "gateway";
  relayHost: string | null;
  /** The addresses Microsoft sees mail come from: the relay's when there is one. */
  addresses: MicrosoftAddress[];
  domains: MicrosoftDomainCheck[];
  /** Warning when a relay is set to go without TLS. */
  tls: "ok" | "warning";
}

/** A Verified Mark or Common Mark certificate for BIMI. */
export interface BimiCertificate {
  kind: "vmc" | "cmc" | "unknown";
  subject: string;
  issuer: string;
  notBefore: number;
  notAfter: number;
  expired: boolean;
  /** The DNS names in the certificate. */
  names: string[];
  coversDomain: boolean;
  /** The certificate carries the logo (RFC 3709). */
  hasLogotype: boolean;
}

export type BimiPublishedStatus = "ok" | "warning" | "missing" | "wrong" | "error";

/** A domain's BIMI logo, its record and what it needs. */
export interface BimiView {
  enabled: boolean;
  hasSvg: boolean;
  title: string;
  svgUpdatedAt: number | null;
  svgBytes: number | null;
  logoUrl: string;
  certificateUrl: string | null;
  certificate: BimiCertificate | null;
  /** The TXT record to publish at default._bimi.<domain>. */
  record: { name: string; value: string };
  /** Null while off or not checked. */
  published: null | { status: BimiPublishedStatus; found: string[]; note: string | null; checkedAt: number };
  dmarc: {
    status: "ok" | "weak" | "missing" | "unknown";
    policy: string | null;
    pct: number | null;
    subdomainPolicy: string | null;
    record: string | null;
  };
  /** The domain has a pixel logo for profile pictures. */
  domainLogo: boolean;
}

/** GET /api/admin/uwuauth: the pairing with UwUAuth (docs/uwuauth.md). */
export interface UwuauthView {
  paired: boolean;
  pairing: {
    url: string;
    issuer: string;
    name: string;
    version: string;
    appId: string;
    manageUrl: string;
    pairedAt: number;
    pairedBy: string;
    privateNetwork: boolean;
  } | null;
  /** The login button is on and points at the paired UwUAuth. */
  loginActive: boolean;
  scimUrl: string;
  redirectUri: string;
  /** Settings the config file holds: pairing cannot change them. */
  locked: string[];
}

/** A honeypot trap: a decoy (any password opens the fake mailbox) or a bait (only its own password). */
export interface HoneypotTrap {
  login: string;
  /** Language of the fake mailbox content, e.g. "de". */
  language: string;
  /** Unix time. */
  createdAt: number;
  /** A real address has this name now: the trap does nothing. */
  hidden: boolean;
}

/** One line of the honeypot log; every string is cleaned and cut by the server. */
export interface HoneypotEvent {
  id: number;
  /** Unix time. */
  at: number;
  ip: string;
  login: string;
  protocol: string;
  /** What the program said it is: User-Agent, EHLO name or IMAP ID. */
  client: string;
  kind: string;
  /** For a login the class of the password tried (common, domain, bait, other), never the password. */
  detail: string;
  /** The mail it tried to send is kept: `/api/admin/honeypot/mails/{id}`. */
  mail: boolean;
}

/** A mail a decoy login tried to send. It never left; every string is cleaned by the server. */
export interface HoneypotMail {
  recipients: string[];
  /** All recipients; `recipients` holds the first 100. */
  recipientCount: number;
  /** Bytes of the whole mail. */
  size: number;
  /** Only the start of the mail is kept. */
  cut: boolean;
  from: string;
  subject: string;
  text: string;
  raw: string;
}

/** A network kept away from real accounts after a trap was touched. */
export interface HoneypotBlock {
  network: string;
  ip: string;
  login: string;
  /** Unix time. */
  since: number;
  /** Unix time. */
  until: number;
}

/** Something a spam trap caught, filed as junk until `until` (docs/honeypot.md, part A). */
export interface TrapBlock {
  kind: "network" | "domain" | "address" | "link" | "digest";
  value: string;
  /** The trap address that caught it last. */
  trap: string;
  hits: number;
  /** Unix time. */
  since: number;
  /** Unix time. */
  until: number;
}

export interface TrapCatches {
  trap: string;
  hits: number;
  /** Unix time. */
  lastAt: number;
}

/** Where an address comes from, looked up in a list on the server. */
export interface AddressOrigin {
  /** ISO 3166 code, or empty. */
  country: string;
  asn: number;
  operator: string;
}

export interface HoneypotView {
  decoys: HoneypotTrap[];
  baits: HoneypotTrap[];
  /** Logins attackers tried that do not exist here, as decoy candidates. */
  suggestions: string[];
  events: HoneypotEvent[];
  blocks: HoneypotBlock[];
  /** By address of the events and blocks; unknown addresses are missing. */
  origins: Partial<Record<string, AddressOrigin>>;
  trapCatches: TrapCatches[];
  trapBlocks: TrapBlock[];
  languages: string[];
}
