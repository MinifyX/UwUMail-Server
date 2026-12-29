import { NyuScene } from "@/components/nyu/scenes";
import { Button, Dialog, IconButton, Field, TextInput, Select, EmptyState, Card, ICONS } from "@uwusuite/design";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { CopyButton } from "@/components/ui/Page";
import { useT } from "@/i18n";
import {
  api,
  type AddressOrigin,
  type HoneypotEvent,
  type HoneypotMail,
  type HoneypotTrap,
  type HoneypotView,
  type TrapBlock,
} from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { formatBytes, formatDateTime } from "@/lib/format";
import { toast } from "@/state/toasts";

type TrapKind = "decoys" | "baits";

function displayName(code: string, language: string, type: "language" | "region" = "language") {
  try {
    return new Intl.DisplayNames([language], { type }).of(code) ?? code;
  } catch {
    return code;
  }
}

/** Country and network operator of an address, where the server's list knows it. */
function Origin({ origin }: { origin?: AddressOrigin }) {
  const { t, i18n } = useT();
  if (!origin) return null;
  const operator = `AS${origin.asn} ${origin.operator}`.trim();
  return (
    <span className="block font-sans text-[12px] break-words text-muted">
      <span className="sr-only">{t("logs.honeypot.events.origin")}: </span>
      {origin.country ? `${displayName(origin.country, i18n.language, "region")} · ${operator}` : operator}
    </span>
  );
}

const PASSWORD_KINDS = ["common", "domain", "bait", "other"];

/** What was done; for a login the server only says what kind of password it was. */
function EventDetail({ event }: { event: HoneypotEvent }) {
  const { t } = useT();
  if (!event.detail) return null;
  if ((event.kind === "login" || event.kind === "loginFailed") && PASSWORD_KINDS.includes(event.detail)) {
    const kind = t(`logs.honeypot.events.passwordKinds.${event.detail}`);
    return <span className="block text-muted">{t("logs.honeypot.events.password", { kind })}</span>;
  }
  return <span className="block font-mono break-all text-muted">{event.detail}</span>;
}

/** Decoys or baits: the list, an add form and, for decoys, logins attackers already tried. */
function TrapCard({ kind, view }: { kind: TrapKind; view: HoneypotView }) {
  const { t, i18n } = useT();
  const queryClient = useQueryClient();
  const errorText = useErrorText();
  const [login, setLogin] = useState("");
  const [language, setLanguage] = useState(view.languages.includes(i18n.language) ? i18n.language : view.languages[0]!);
  const [problem, setProblem] = useState<string | null>(null);
  // A bait's password is shown once, right after it is made, and never again.
  const [password, setPassword] = useState<{ login: string; password: string } | null>(null);
  const refresh = () => void queryClient.invalidateQueries({ queryKey: ["admin", "honeypot"] });

  const add = useMutation({
    mutationFn: (wanted: string) =>
      api<HoneypotTrap | { trap: HoneypotTrap; password: string }>(`/api/admin/honeypot/${kind}`, {
        method: "POST",
        body: { login: wanted, language },
      }),
    onSuccess: (result) => {
      if ("password" in result) setPassword({ login: result.trap.login, password: result.password });
      setLogin("");
      setProblem(null);
      refresh();
    },
    onError: (error) => setProblem(errorText(error)),
  });
  const remove = useMutation({
    mutationFn: (trap: string) =>
      api<void>(`/api/admin/honeypot/${kind}/${encodeURIComponent(trap)}`, { method: "DELETE" }),
    onSuccess: refresh,
    onError: (error) => toast(errorText(error), "error"),
  });

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (login.trim()) add.mutate(login.trim());
  };
  const traps = view[kind];

  return (
    <Card title={t(`logs.honeypot.${kind}.title`)}>
      <div className="flex flex-col gap-4">
        <p className="text-sm text-muted">{t(`logs.honeypot.${kind}.intro`)}</p>
        {kind === "decoys" && <p className="text-sm text-muted">{t("logs.honeypot.decoys.blockNote")}</p>}
        {traps.length === 0 ? (
          <p className="text-[13px] text-muted">{t(`logs.honeypot.${kind}.empty`)}</p>
        ) : (
          <ul className="flex flex-col divide-y divide-hairline">
            {traps.map((trap) => (
              <li key={trap.login} className="flex items-center justify-between gap-3 py-2">
                <span className="min-w-0">
                  <span className="block font-mono text-sm break-all">{trap.login}</span>
                  <span className="block text-[12px] text-muted">
                    {displayName(trap.language, i18n.language)} · {formatDateTime(trap.createdAt, i18n.language)}
                    {trap.hidden && <> · {t("logs.honeypot.hidden")}</>}
                  </span>
                </span>
                <IconButton
                  size="sm"
                  icon={ICONS.delete}
                  label={t("logs.honeypot.remove", { login: trap.login })}
                  disabled={remove.isPending}
                  onClick={() => {
                    if (window.confirm(t("logs.honeypot.removeConfirm", { login: trap.login }))) {
                      remove.mutate(trap.login);
                    }
                  }}
                />
              </li>
            ))}
          </ul>
        )}
        {password && (
          <div role="status" className="rounded-card border border-hairline bg-canvas p-3 text-sm">
            <p>{t("logs.honeypot.baits.password", { login: password.login })}</p>
            <p className="mt-1 flex items-center gap-1">
              <code className="font-mono break-all">{password.password}</code>
              <CopyButton value={password.password} />
            </p>
          </div>
        )}
        <form onSubmit={submit} className="flex flex-col gap-3">
          <Field label={t("logs.honeypot.login")} hint={t(`logs.honeypot.${kind}.hint`)} error={problem}>
            {(id) => (
              <TextInput
                id={id}
                className="font-mono sm:max-w-96"
                type="email"
                autoCapitalize="none"
                spellCheck={false}
                value={login}
                onChange={(event) => {
                  setLogin(event.target.value);
                  setProblem(null);
                }}
              />
            )}
          </Field>
          <div className="flex flex-wrap items-end gap-2">
            <Field label={t("logs.honeypot.language")}>
              {(id) => (
                <Select id={id} value={language} onChange={(event) => setLanguage(event.target.value)}>
                  {view.languages.map((code) => (
                    <option key={code} value={code}>
                      {displayName(code, i18n.language)}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
            <Button type="submit" icon={ICONS.add} busy={add.isPending} disabled={!login.trim()}>
              {t("logs.honeypot.add")}
            </Button>
          </div>
        </form>
        {kind === "decoys" && view.suggestions.length > 0 && (
          <div className="flex flex-col gap-2">
            <p className="text-[13px] text-muted">{t("logs.honeypot.decoys.suggestions")}</p>
            <ul className="flex flex-wrap gap-2">
              {view.suggestions.map((suggestion) => (
                <li key={suggestion}>
                  <Button size="sm" variant="ghost" icon={ICONS.add} onClick={() => add.mutate(suggestion)}>
                    <span className="font-mono">{suggestion}</span>
                  </Button>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </Card>
  );
}

function BlocksCard({ view }: { view: HoneypotView }) {
  const { t, i18n } = useT();
  const queryClient = useQueryClient();
  const errorText = useErrorText();
  const unblock = useMutation({
    mutationFn: (network: string) => api<void>("/api/admin/honeypot/unblock", { method: "POST", body: { network } }),
    onSuccess: (_, network) => {
      toast(t("logs.honeypot.blocks.unblocked", { network }), "success");
      void queryClient.invalidateQueries({ queryKey: ["admin", "honeypot"] });
    },
    onError: (error) => toast(errorText(error), "error"),
  });
  return (
    <Card title={t("logs.honeypot.blocks.title")}>
      <div className="flex flex-col gap-3">
        <p className="text-sm text-muted">{t("logs.honeypot.blocks.intro")}</p>
        {view.blocks.length === 0 ? (
          <p className="text-[13px] text-muted">{t("logs.honeypot.blocks.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y divide-hairline">
            {view.blocks.map((block) => (
              <li key={block.network} className="flex flex-wrap items-center justify-between gap-3 py-2">
                <span className="min-w-0">
                  <span className="block font-mono text-sm break-all">{block.network}</span>
                  <span className="block text-[12px] break-words text-muted">
                    {t("logs.honeypot.blocks.facts", {
                      ip: block.ip,
                      login: block.login,
                      until: formatDateTime(block.until, i18n.language),
                    })}
                  </span>
                  <Origin origin={view.origins[block.ip]} />
                </span>
                <Button
                  size="sm"
                  icon={ICONS.unlocked}
                  busy={unblock.isPending && unblock.variables === block.network}
                  onClick={() => unblock.mutate(block.network)}
                >
                  {t("logs.honeypot.blocks.unblock")}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Card>
  );
}

/** What the spam traps caught: hits per trap and what is filed as junk because of it. */
function TrapBlocksCard({ view }: { view: HoneypotView }) {
  const { t, i18n } = useT();
  const queryClient = useQueryClient();
  const errorText = useErrorText();
  const remove = useMutation({
    mutationFn: (block: TrapBlock) =>
      api<void>("/api/admin/honeypot/trap-blocks/delete", {
        method: "POST",
        body: { kind: block.kind, value: block.value },
      }),
    onSuccess: (_, block) => {
      toast(t("logs.honeypot.trapBlocks.removed", { value: block.value }), "success");
      void queryClient.invalidateQueries({ queryKey: ["admin", "honeypot"] });
    },
    onError: (error) => toast(errorText(error), "error"),
  });
  return (
    <Card title={t("logs.honeypot.trapBlocks.title")}>
      <div className="flex flex-col gap-3">
        <p className="text-sm text-muted">{t("logs.honeypot.trapBlocks.intro")}</p>
        {view.trapCatches.length > 0 && (
          <ul className="flex flex-col gap-1">
            {view.trapCatches.map((catches) => (
              <li key={catches.trap} className="text-[13px] break-words">
                {t("logs.honeypot.trapBlocks.catches", {
                  trap: catches.trap,
                  count: catches.hits,
                  at: formatDateTime(catches.lastAt, i18n.language),
                })}
              </li>
            ))}
          </ul>
        )}
        {view.trapBlocks.length === 0 ? (
          <p className="text-[13px] text-muted">{t("logs.honeypot.trapBlocks.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y divide-hairline">
            {view.trapBlocks.map((block) => (
              <li
                key={`${block.kind}:${block.value}`}
                className="flex flex-wrap items-center justify-between gap-3 py-2"
              >
                <span className="min-w-0">
                  <span className="block text-[12px] text-muted">
                    {t(`logs.honeypot.trapBlocks.kind.${block.kind}`)}
                  </span>
                  <span className="block font-mono text-sm break-all">{block.value}</span>
                  <span className="block text-[12px] break-words text-muted">
                    {t("logs.honeypot.trapBlocks.facts", {
                      trap: block.trap,
                      count: block.hits,
                      until: formatDateTime(block.until, i18n.language),
                    })}
                  </span>
                </span>
                <IconButton
                  size="sm"
                  icon={ICONS.delete}
                  label={t("logs.honeypot.trapBlocks.remove", { value: block.value })}
                  disabled={remove.isPending}
                  onClick={() => remove.mutate(block)}
                />
              </li>
            ))}
          </ul>
        )}
      </div>
    </Card>
  );
}

/** What a decoy login tried to send. Text only: nothing of the mail is rendered, linked or loaded. */
function MailDialog({ id, onClose }: { id: number; onClose: () => void }) {
  const { t, i18n } = useT();
  const mail = useQuery({
    queryKey: ["admin", "honeypot", "mail", id],
    queryFn: () => api<HoneypotMail>(`/api/admin/honeypot/mails/${id}`),
  });
  const kept = mail.data;
  const more = kept ? kept.recipientCount - kept.recipients.length : 0;
  const box =
    "max-h-80 overflow-auto rounded-card border border-hairline p-3 font-mono text-[13px] break-words whitespace-pre-wrap";
  return (
    <Dialog open onClose={onClose} title={t("logs.honeypot.events.mail.title")} width="lg">
      <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
        {mail.isError ? (
          <LoadError error={mail.error} onRetry={() => void mail.refetch()} />
        ) : !kept ? (
          <Loading />
        ) : (
          <>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-[13px]">
              <dt className="text-muted">{t("logs.honeypot.events.mail.from")}</dt>
              <dd className="font-mono break-all">{kept.from || "–"}</dd>
              <dt className="text-muted">{t("logs.honeypot.events.mail.to")}</dt>
              <dd className="font-mono break-all">
                {kept.recipients.join(", ")}
                {more > 0 && ` ${t("logs.honeypot.events.mail.more", { count: more })}`}
              </dd>
              <dt className="text-muted">{t("logs.honeypot.events.mail.subject")}</dt>
              <dd className="break-words">{kept.subject || "–"}</dd>
              <dt className="text-muted">{t("logs.honeypot.events.mail.size")}</dt>
              <dd>{formatBytes(kept.size, i18n.language)}</dd>
            </dl>
            {kept.cut && <p className="text-[13px] text-muted">{t("logs.honeypot.events.mail.cut")}</p>}
            {kept.text ? (
              <pre className={box} tabIndex={0} role="region" aria-label={t("logs.honeypot.events.mail.text")}>
                {kept.text}
              </pre>
            ) : (
              <p className="text-[13px] text-muted">{t("logs.honeypot.events.mail.noText")}</p>
            )}
            <details>
              <summary className="cursor-pointer text-[13px] font-semibold">
                {t("logs.honeypot.events.mail.source")}
              </summary>
              <pre
                className={`mt-2 ${box}`}
                tabIndex={0}
                role="region"
                aria-label={t("logs.honeypot.events.mail.source")}
              >
                {kept.raw}
              </pre>
            </details>
          </>
        )}
      </div>
    </Dialog>
  );
}

function EventsCard({
  view,
  filter,
  setFilter,
}: {
  view: HoneypotView;
  filter: Filter;
  setFilter: (f: Filter) => void;
}) {
  const { t, i18n } = useT();
  const [draft, setDraft] = useState(filter);
  const [mail, setMail] = useState<number | null>(null);
  return (
    <Card title={t("logs.honeypot.events.title")}>
      <div className="flex flex-col gap-4">
        <form
          className="flex flex-wrap items-end gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            setFilter({ ip: draft.ip.trim(), login: draft.login.trim() });
          }}
        >
          <Field label={t("logs.honeypot.events.ip")}>
            {(id) => (
              <TextInput
                id={id}
                className="font-mono sm:w-56"
                spellCheck={false}
                value={draft.ip}
                onChange={(event) => setDraft({ ...draft, ip: event.target.value })}
              />
            )}
          </Field>
          <Field label={t("logs.honeypot.login")}>
            {(id) => (
              <TextInput
                id={id}
                className="font-mono sm:w-64"
                autoCapitalize="none"
                spellCheck={false}
                value={draft.login}
                onChange={(event) => setDraft({ ...draft, login: event.target.value })}
              />
            )}
          </Field>
          <Button type="submit" icon={ICONS.search}>
            {t("logs.honeypot.events.filter")}
          </Button>
        </form>
        {view.events.length === 0 ? (
          <EmptyState
            compact
            art={<NyuScene name="emptyFolder" />}
            title={t("logs.honeypot.events.empty.title")}
            body={t("logs.honeypot.events.empty.body")}
          />
        ) : (
          <div
            className="relative overflow-x-auto rounded-card border border-hairline"
            role="region"
            aria-labelledby="honeypot-events-caption"
            tabIndex={0}
          >
            <table className="w-full min-w-[760px] text-left text-[13px]">
              <caption id="honeypot-events-caption" className="sr-only">
                {t("logs.honeypot.events.title")}
              </caption>
              <thead className="border-b border-hairline text-[12px] font-bold tracking-wide text-muted uppercase">
                <tr>
                  <th className="px-3 py-2">{t("logs.honeypot.events.when")}</th>
                  <th className="px-3 py-2">{t("logs.honeypot.events.ip")}</th>
                  <th className="px-3 py-2">{t("logs.honeypot.login")}</th>
                  <th className="px-3 py-2">{t("logs.honeypot.events.what")}</th>
                  <th className="px-3 py-2">{t("logs.honeypot.events.client")}</th>
                </tr>
              </thead>
              <tbody>
                {view.events.map((event) => (
                  <tr key={event.id} className="border-b border-hairline align-top last:border-b-0">
                    <td className="px-3 py-1.5 whitespace-nowrap text-muted tabular-nums">
                      {formatDateTime(event.at, i18n.language)}
                    </td>
                    <td className="px-3 py-1.5">
                      <span className="font-mono break-all">{event.ip}</span>
                      <Origin origin={view.origins[event.ip]} />
                    </td>
                    <td className="px-3 py-1.5 font-mono break-all">{event.login}</td>
                    <td className="px-3 py-1.5">
                      <span className="font-semibold">
                        {event.protocol.toUpperCase()} · {t(`logs.honeypot.kinds.${event.kind}`, event.kind)}
                      </span>
                      <EventDetail event={event} />
                      {event.mail && (
                        <Button size="sm" className="mt-1" icon={ICONS.mail} onClick={() => setMail(event.id)}>
                          {t("logs.honeypot.events.mail.open")}
                        </Button>
                      )}
                    </td>
                    <td className="px-3 py-1.5 wrap-anywhere text-muted">{event.client}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {mail !== null && <MailDialog id={mail} onClose={() => setMail(null)} />}
      </div>
    </Card>
  );
}

type Filter = { ip: string; login: string };

/** The honeypot: traps, what was done in them, and the networks kept away from real accounts. */
export function HoneypotPage() {
  const { t } = useT();
  const [filter, setFilter] = useState<Filter>({ ip: "", login: "" });
  const honeypot = useQuery({
    queryKey: ["admin", "honeypot", filter],
    queryFn: () => api<HoneypotView>(`/api/admin/honeypot?${new URLSearchParams(filter)}`),
    placeholderData: keepPreviousData,
    refetchInterval: 15_000,
  });

  if (honeypot.isPending) return <Loading />;
  if (honeypot.isError) return <LoadError error={honeypot.error} onRetry={() => void honeypot.refetch()} />;
  return (
    <div className="flex flex-col gap-5">
      <div className="grid gap-5 lg:grid-cols-2">
        <TrapCard kind="decoys" view={honeypot.data} />
        <TrapCard kind="baits" view={honeypot.data} />
      </div>
      <BlocksCard view={honeypot.data} />
      <TrapBlocksCard view={honeypot.data} />
      <EventsCard view={honeypot.data} filter={filter} setFilter={setFilter} />
      <Card title={t("logs.honeypot.rulesTitle")}>
        <ul className="flex list-disc flex-col gap-1.5 pl-5 text-sm text-muted">
          <li>{t("logs.honeypot.rules.fake")}</li>
          <li>{t("logs.honeypot.rules.nothingLeaves")}</li>
          <li>{t("logs.honeypot.rules.block")}</li>
          <li>{t("logs.honeypot.rules.never")}</li>
        </ul>
      </Card>
    </div>
  );
}
