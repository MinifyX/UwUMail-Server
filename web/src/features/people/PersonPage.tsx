import { Button, IconButton, Field, Select, TextInput, Toggle, Card, ICONS, Icon, cx, Dialog } from "@uwusuite/design";
import { useQuery } from "@tanstack/react-query";
import { useState, type FormEvent, type ReactNode } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { KeyValue } from "@/components/ui/Page";
import { ConfirmDiscardDialog } from "@/components/ui/ConfirmDiscardDialog";
import { PageTitle } from "@/components/ui/PageTitle";
import { useT } from "@/i18n";
import { AppPasswordRow } from "@/features/security/AppPasswordsCard";
import { OAuthGrantRow, SignOutAppDialog } from "@/features/security/OAuthAppsCard";
import { SecretBox } from "@/features/security/SecurityBits";
import {
  api,
  type AppPasswordCreated,
  type AppPasswordInfo,
  type OAuthGrantInfo,
  type PasswordLinkCreated,
  type Person,
  type Protocols,
  type Session,
  type SettingsView,
} from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { formatDate } from "@/lib/format";
import { Link, navigate } from "@/lib/router";
import { toast } from "@/state/toasts";
import { ConfirmCloseSecretDialog } from "@/components/ui/ConfirmCloseSecretDialog";
import { LinkBox, QuotaSelect } from "./CreatePersonDialog";
import { PersonMaskedPolicyCard } from "./MaskedPolicyCard";
import { AdminPill, PersonAvatar, ServicePill, StatusPill, StorageLine } from "./PersonBits";
import { ConvertToShared, EndShared, SharedMailboxPill, SharedMembersCard } from "./SharedMailboxes";
import {
  useAddAlias,
  useCreatePasswordLink,
  useCreateServicePassword,
  useRevokeServicePassword,
  useMailDomains,
  usePerson,
  usePurgePerson,
  useRemoveAlias,
  useResetSecondFactors,
  useSetAliasLimit,
  useSetExternalForwarding,
  useSetSendAsDomains,
  useRestorePerson,
  useRevokePersonGrant,
  useSetAuthSource,
  useSetPassword,
  useTrashPerson,
  useUpdatePerson,
} from "./queries";
import { PictureCard } from "@/features/pictures/PictureCard";
import { PersonAiCard } from "@/features/ai/PersonAiCard";

function Banner({
  tone,
  children,
  action,
}: {
  tone: "pink" | "warning" | "danger";
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div
      className={cx(
        "flex flex-wrap items-center justify-between gap-3 rounded-card px-4 py-3 text-sm font-medium",
        tone === "pink" && "bg-accent-tint text-accent-ink",
        tone === "warning" && "bg-warning-tint text-warning-ink",
        tone === "danger" && "bg-danger-tint text-danger-ink",
      )}
    >
      <span>{children}</span>
      {action}
    </div>
  );
}

function NameField({ person }: { person: Person }) {
  const { t } = useT();
  const [name, setName] = useState(person.name);
  const update = useUpdatePerson(person.login, () => t("people.toasts.saved"));
  const changed = name.trim() !== person.name;
  return (
    <form
      className="flex items-end gap-2"
      onSubmit={(event) => {
        event.preventDefault();
        if (changed) update.mutate({ name: name.trim() });
      }}
    >
      <Field label={t("people.detail.name")} className="flex-1">
        {(id) => <TextInput id={id} value={name} onChange={(event) => setName(event.target.value)} />}
      </Field>
      {changed && (
        <Button type="submit" variant="primary" busy={update.isPending}>
          {t("common.save")}
        </Button>
      )}
    </form>
  );
}

const ALIAS_LIMITS = [0, 3, 5, 10, 25, 50];

function AliasLimit({ person }: { person: Person }) {
  const { t } = useT();
  const errorText = useErrorText();
  const save = useSetAliasLimit(person.login);
  if (person.aliasLimit === undefined) return null;
  const options = ALIAS_LIMITS.includes(person.aliasLimit)
    ? ALIAS_LIMITS
    : [...ALIAS_LIMITS, person.aliasLimit].sort((a, b) => a - b);
  return (
    <Field label={t("people.detail.aliasLimit")} hint={t("people.detail.aliasLimitHint")} className="mt-3">
      {(id) => (
        <Select
          id={id}
          value={person.aliasLimit}
          disabled={save.isPending}
          onChange={(event) =>
            save.mutate(Number(event.target.value), { onError: (error) => toast(errorText(error), "error") })
          }
        >
          {options.map((limit) => (
            <option key={limit} value={limit}>
              {limit === 0 ? t("people.detail.aliasLimitNone") : t("people.detail.aliasLimitCount", { count: limit })}
            </option>
          ))}
        </Select>
      )}
    </Field>
  );
}

/** Domains the person may send as with any address, e.g. for a shared office. Pro mode, or once set. */
function SendAsDomains({ person }: { person: Person }) {
  const { t } = useT();
  const errorText = useErrorText();
  const domains = useMailDomains();
  const save = useSetSendAsDomains(person.login);
  const chosen = person.sendAsDomains;
  if (chosen === undefined || !domains.data) return null;
  const toggle = (name: string, on: boolean) => {
    const next = on ? [...chosen, name] : chosen.filter((domain) => domain !== name);
    save.mutate(next, {
      onSuccess: () => toast(t("people.toasts.saved"), "success"),
      onError: (error) => toast(errorText(error), "error"),
    });
  };
  return (
    <div className="mt-4 flex flex-col gap-3 border-t border-hairline pt-4">
      <div>
        <h3 className="text-sm font-semibold">{t("people.detail.sendAs")}</h3>
        <p className="text-[13px] text-muted">{t("people.detail.sendAsHint")}</p>
      </div>
      {domains.data.map((domain) => (
        <Toggle
          key={domain.name}
          checked={chosen.includes(domain.name)}
          disabled={save.isPending}
          onChange={(on) => toggle(domain.name, on)}
          label={t("people.detail.sendAsDomain", { domain: domain.name })}
        />
      ))}
    </div>
  );
}

function Addresses({ person, editable }: { person: Person; editable: boolean }) {
  const { t } = useT();
  const domains = useMailDomains();
  const [localPart, setLocalPart] = useState("");
  const [domain, setDomain] = useState("");
  const add = useAddAlias(person.login, (address) => t("people.toasts.aliasAdded", { address }));
  const remove = useRemoveAlias(person.login, (address) => t("people.toasts.aliasRemoved", { address }));
  const chosenDomain = domain || domains.data?.[0]?.name || "";

  const submit = (event: FormEvent) => {
    event.preventDefault();
    add.mutate(`${localPart.trim()}@${chosenDomain}`, { onSuccess: () => setLocalPart("") });
  };

  return (
    <Card title={t("people.detail.addresses")}>
      <ul className="flex flex-col">
        {person.addresses.map((address) => (
          <li
            key={address.address}
            className="flex min-h-11 items-center justify-between gap-3 border-b border-hairline last:border-b-0"
          >
            <span className="min-w-0">
              <span className="block truncate text-sm font-semibold">{address.address}</span>
              <span className="block text-[12px] text-muted">
                {address.kind === "primary" ? t("people.detail.primary") : t("people.detail.alias")}
              </span>
            </span>
            {editable && address.kind === "alias" && (
              <IconButton
                size="sm"
                icon={ICONS.close}
                label={t("people.detail.removeAlias", { address: address.address })}
                onClick={() => remove.mutate(address.address)}
              />
            )}
          </li>
        ))}
      </ul>
      {editable && (
        <form className="mt-3 flex flex-wrap items-center gap-2" onSubmit={submit}>
          <TextInput
            required
            aria-label={t("people.create.localPart")}
            placeholder={t("people.create.localPart")}
            className="h-10 min-w-0 flex-1 basis-32"
            autoCapitalize="none"
            spellCheck={false}
            value={localPart}
            onChange={(event) => setLocalPart(event.target.value.replace(/[@\s]/g, ""))}
          />
          {/* "@" and the domain stay together when the row wraps on phones. */}
          <span className="flex min-w-0 flex-1 basis-44 items-center gap-2">
            <span className="text-muted">@</span>
            {(domains.data?.length ?? 0) > 1 ? (
              <Select
                aria-label={t("people.create.domain")}
                className="min-w-0 flex-1 [&_select]:h-10"
                value={chosenDomain}
                onChange={(event) => setDomain(event.target.value)}
              >
                {domains.data?.map((entry) => (
                  <option key={entry.name} value={entry.name}>
                    {entry.name}
                  </option>
                ))}
              </Select>
            ) : (
              <span className="text-sm font-semibold">{chosenDomain}</span>
            )}
          </span>
          <Button type="submit" icon={ICONS.add} busy={add.isPending}>
            {t("people.detail.addAlias")}
          </Button>
        </form>
      )}
      {editable && person.role !== "service" && <AliasLimit person={person} />}
      {editable && !person.sharedMailbox && <SendAsDomains person={person} />}
    </Card>
  );
}

/** Which protocols this account may use, and where its mail goes while it has no mailbox. */
function ProtocolCard({ person }: { person: Person }) {
  const { t } = useT();
  const update = useUpdatePerson(person.login, () => t("people.toasts.saved"));
  const rows: { key: keyof Protocols; hint?: boolean }[] = [
    { key: "smtp", hint: true },
    { key: "imap", hint: true },
    { key: "jmap", hint: true },
    { key: "caldav" },
    { key: "carddav" },
  ];
  return (
    <Card title={t("people.protocols.title")}>
      <p className="mb-4 text-[13px] text-muted">{t("people.protocols.hint")}</p>
      <div className="flex flex-col gap-3">
        {rows.map(({ key, hint }) => (
          <Toggle
            key={key}
            checked={person.protocols[key]}
            disabled={update.isPending}
            onChange={(on) => update.mutate({ protocols: { ...person.protocols, [key]: on } })}
            label={t(`people.protocols.${key}`)}
            description={hint ? t(`people.protocols.${key}Hint`) : undefined}
          />
        ))}
      </div>
      {person.hasMailbox && person.role !== "service" && (
        <div className="mt-4 border-t border-hairline pt-4">
          <Toggle
            checked={person.webmail}
            disabled={update.isPending}
            onChange={(on) => update.mutate({ webmail: on })}
            label={t("people.protocols.webmail")}
            description={t("people.protocols.webmailHint")}
          />
        </div>
      )}
      {(person.protocols.smtp || person.internalOnly) && !person.sharedMailbox && (
        <div className="mt-4 border-t border-hairline pt-4">
          <Toggle
            checked={person.internalOnly}
            disabled={update.isPending}
            onChange={(on) => update.mutate({ internalOnly: on })}
            label={t("people.protocols.internalOnly")}
            description={t("people.protocols.internalOnlyHint")}
          />
        </div>
      )}
      {!person.hasMailbox && (
        <div className="mt-4 flex flex-col gap-3 border-t border-hairline pt-4">
          <p className="text-[13px] text-warning-ink">{t("people.protocols.noMailbox")}</p>
          <RedirectField key={person.redirectTo} person={person} />
        </div>
      )}
    </Card>
  );
}

/** Without a mailbox the mail has to go somewhere, or be refused at the door. */
function RedirectField({ person }: { person: Person }) {
  const { t } = useT();
  const [address, setAddress] = useState(person.redirectTo);
  const update = useUpdatePerson(person.login, () => t("people.toasts.saved"));
  const changed = address.trim() !== person.redirectTo;
  return (
    <form
      className="flex items-end gap-2"
      onSubmit={(event) => {
        event.preventDefault();
        if (changed) update.mutate({ redirectTo: address.trim() });
      }}
    >
      <Field label={t("people.protocols.redirect")} hint={t("people.protocols.redirectHint")} className="flex-1">
        {(id) => (
          <TextInput
            id={id}
            type="email"
            autoComplete="off"
            spellCheck={false}
            value={address}
            onChange={(event) => setAddress(event.target.value)}
          />
        )}
      </Field>
      {changed && (
        <Button type="submit" variant="primary" busy={update.isPending}>
          {t("common.save")}
        </Button>
      )}
    </form>
  );
}

/** Turns a person into a mailbox for a program, or back. Both ways keep the mail. */
function Convert({ person }: { person: Person }) {
  const { t } = useT();
  const errorText = useErrorText();
  const service = person.role === "service";
  const [asking, setAsking] = useState(false);
  const update = useUpdatePerson(person.login, () =>
    t(service ? "people.toasts.becamePerson" : "people.toasts.becameService", { login: person.login }),
  );
  const which = service ? "ToPerson" : "ToService";
  return (
    <div className="flex flex-col items-start gap-2 border-t border-hairline pt-4 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
      <p className="min-w-0 flex-1 text-[13px] text-muted">{t(`people.detail.convert${which}Hint`)}</p>
      <Button icon={service ? ICONS.account : ICONS.bot} onClick={() => setAsking(true)}>
        {t(`people.detail.convert${which}`)}
      </Button>
      <Dialog
        open={asking}
        onClose={() => setAsking(false)}
        title={t(`people.detail.convert${which}Title`, { login: person.login })}
        width="sm"
      >
        <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
          <p className="text-sm text-muted">{t(`people.detail.convert${which}Body`)}</p>
          {update.isError && (
            <p role="alert" className="text-[13px] text-danger-ink">
              {errorText(update.error)}
            </p>
          )}
          <div className="flex justify-end gap-2">
            <Button onClick={() => setAsking(false)}>{t("common.cancel")}</Button>
            <Button
              variant="primary"
              icon={service ? ICONS.account : ICONS.bot}
              busy={update.isPending}
              onClick={() => update.mutate({ service: !service }, { onSuccess: () => setAsking(false) })}
            >
              {t(`people.detail.convert${which}`)}
            </Button>
          </div>
        </div>
      </Dialog>
    </div>
  );
}

/** A service signs in nowhere, so an admin keeps its app passwords here. */
function ServiceAccess({ person }: { person: Person }) {
  const { t } = useT();
  const errorText = useErrorText();
  const create = useCreateServicePassword(person.login);
  const revoke = useRevokeServicePassword(person.login, (name) => t("people.toasts.appPasswordRevoked", { name }));
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [created, setCreated] = useState<AppPasswordCreated | null>(null);
  const [confirmingSecret, setConfirmingSecret] = useState(false);
  const [revoking, setRevoking] = useState<AppPasswordInfo | null>(null);
  const list = person.appPasswordList ?? [];

  const closeCreate = () => {
    setCreating(false);
    setCreated(null);
    setName("");
  };
  const requestCloseCreate = () => {
    // The secret is on screen once and nowhere else, so leaving is worth a question.
    if (created) setConfirmingSecret(true);
    else closeCreate();
  };

  return (
    <Card
      title={t("people.serviceAccess.title")}
      aside={
        <Button size="sm" icon={ICONS.add} onClick={() => setCreating(true)}>
          {t("people.serviceAccess.create")}
        </Button>
      }
    >
      <p className="mb-3 text-[13px] text-muted">{t("people.serviceAccess.hint")}</p>
      {list.length === 0 ? (
        <p className="text-sm text-muted">{t("people.serviceAccess.none")}</p>
      ) : (
        <ul className="flex flex-col">
          {list.map((appPassword) => (
            <AppPasswordRow key={appPassword.id} appPassword={appPassword} onRevoke={() => setRevoking(appPassword)} />
          ))}
        </ul>
      )}

      <Dialog
        open={creating || created !== null}
        onClose={requestCloseCreate}
        title={t(created ? "people.serviceAccess.createdTitle" : "people.serviceAccess.create")}
        width="sm"
      >
        {created ? (
          <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
            <p className="text-sm text-muted">{t("people.created.body")}</p>
            <SecretBox login={person.login} secret={created.secret} />
            <div className="flex justify-end">
              <Button variant="primary" onClick={closeCreate}>
                {t("common.done")}
              </Button>
            </div>
          </div>
        ) : (
          <form
            className="flex flex-col gap-4 px-6 pt-1 pb-6"
            onSubmit={(event) => {
              event.preventDefault();
              create.mutate(name.trim(), { onSuccess: setCreated });
            }}
          >
            <Field label={t("people.serviceAccess.name")}>
              {(id) => (
                <TextInput
                  id={id}
                  autoFocus
                  required
                  maxLength={60}
                  placeholder={t("people.serviceAccess.namePlaceholder")}
                  value={name}
                  onChange={(event) => setName(event.target.value)}
                />
              )}
            </Field>
            {create.isError && (
              <p role="alert" className="text-[13px] text-danger-ink">
                {errorText(create.error)}
              </p>
            )}
            <div className="flex justify-end gap-2">
              <Button onClick={requestCloseCreate}>{t("common.cancel")}</Button>
              <Button type="submit" variant="primary" busy={create.isPending}>
                {t("people.serviceAccess.create")}
              </Button>
            </div>
          </form>
        )}
      </Dialog>

      <ConfirmCloseSecretDialog
        open={confirmingSecret}
        onBack={() => setConfirmingSecret(false)}
        onClose={() => {
          setConfirmingSecret(false);
          closeCreate();
        }}
      />

      <Dialog
        open={revoking !== null}
        onClose={() => setRevoking(null)}
        title={t("people.serviceAccess.revokeTitle", { name: revoking?.name ?? "" })}
        width="sm"
      >
        <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
          <p className="text-sm text-muted">{t("people.serviceAccess.revokeBody")}</p>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setRevoking(null)}>{t("common.cancel")}</Button>
            <Button
              variant="danger"
              icon={ICONS.delete}
              busy={revoke.isPending}
              onClick={() => revoking && revoke.mutate(revoking, { onSuccess: () => setRevoking(null) })}
            >
              {t("security.appPasswords.revoke")}
            </Button>
          </div>
        </div>
      </Dialog>
    </Card>
  );
}

/**
 * Where the person's password is checked (docs/login-oidc-ldap.md): here or at the LDAP directory.
 * Only shown once a directory is set up, or when the person does not sign in here anyway.
 */
function PasswordSource({ person }: { person: Person }) {
  const { t } = useT();
  const errorText = useErrorText();
  const settings = useQuery({
    queryKey: ["admin", "settings"],
    queryFn: () => api<SettingsView>("/api/admin/settings"),
  });
  const setSource = useSetAuthSource(person.login);
  const [asking, setAsking] = useState<"local" | "ldap" | null>(null);
  const source = person.authSource ?? "local";
  const ldap = Boolean(settings.data?.settings.find((setting) => setting.key === "auth.ldap.enabled")?.value);
  if (!ldap && source === "local") return null;

  return (
    <div className="mb-4 flex flex-col gap-2 border-b border-hairline pb-4">
      <Field
        label={t("people.authSource.label")}
        hint={source === "oidc" ? t("people.authSource.oidcHint") : t("people.authSource.hint")}
      >
        {(id) => (
          <Select
            id={id}
            value={source}
            disabled={setSource.isPending}
            onChange={(event) => setAsking(event.target.value === "ldap" ? "ldap" : "local")}
          >
            <option value="local">{t("people.authSource.local")}</option>
            <option value="ldap">{t("people.authSource.ldap")}</option>
            {source === "oidc" && (
              <option value="oidc" disabled>
                {t("people.authSource.oidc")}
              </option>
            )}
          </Select>
        )}
      </Field>
      <Dialog
        open={asking !== null}
        onClose={() => setAsking(null)}
        title={t(asking === "ldap" ? "people.authSource.toLdapTitle" : "people.authSource.toLocalTitle", {
          login: person.login,
        })}
        width="sm"
      >
        <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
          <p className="text-sm text-muted">
            {t(asking === "ldap" ? "people.authSource.toLdapBody" : "people.authSource.toLocalBody")}
          </p>
          {setSource.isError && (
            <p role="alert" className="text-[13px] text-danger-ink">
              {errorText(setSource.error)}
            </p>
          )}
          <div className="flex justify-end gap-2">
            <Button onClick={() => setAsking(null)}>{t("common.cancel")}</Button>
            <Button
              variant="primary"
              busy={setSource.isPending}
              onClick={() =>
                asking &&
                setSource.mutate(asking, {
                  onSuccess: () => {
                    toast(t("people.toasts.saved"), "success");
                    setAsking(null);
                  },
                })
              }
            >
              {t("people.authSource.switch")}
            </Button>
          </div>
        </div>
      </Dialog>
    </div>
  );
}

/** Apps the person signed in with OAuth; an admin can sign one out, e.g. for a lost phone. */
function PersonOAuthApps({ person }: { person: Person }) {
  const { t } = useT();
  const revoke = useRevokePersonGrant(person.login, (name) => t("security.oauthApps.signedOut", { name }));
  const [revoking, setRevoking] = useState<OAuthGrantInfo | null>(null);
  const grants = person.oauthGrants ?? [];
  if (grants.length === 0) return null;
  return (
    <Card title={t("security.oauthApps.title")}>
      <ul className="flex flex-col">
        {grants.map((grant) => (
          <OAuthGrantRow key={grant.id} grant={grant} onRevoke={() => setRevoking(grant)} />
        ))}
      </ul>
      <SignOutAppDialog
        grant={revoking}
        busy={revoke.isPending}
        onClose={() => setRevoking(null)}
        onConfirm={(grant) => revoke.mutate(grant, { onSuccess: () => setRevoking(null) })}
      />
    </Card>
  );
}

function Access({ person }: { person: Person }) {
  const { t } = useT();
  const errorText = useErrorText();
  const createLink = useCreatePasswordLink(person.login);
  const setPassword = useSetPassword(person.login);
  const [link, setLink] = useState<PasswordLinkCreated | null>(null);
  const [password, setPasswordValue] = useState("");

  if (person.authSource === "ldap") {
    return (
      <Card title={t("people.detail.access")}>
        <PasswordSource person={person} />
        <p className="text-[13px] text-muted">{t("people.authSource.inDirectory")}</p>
      </Card>
    );
  }
  return (
    <Card title={t("people.detail.access")}>
      <PasswordSource person={person} />
      <p className="mb-3 text-[13px] text-muted">{t("people.detail.accessHint")}</p>
      {link ? (
        <LinkBox link={link} />
      ) : (
        <Button
          icon={ICONS.secret}
          busy={createLink.isPending}
          onClick={() => createLink.mutate(undefined, { onSuccess: setLink })}
        >
          {person.status === "invited" ? t("people.detail.createInvite") : t("people.detail.createLink")}
        </Button>
      )}
      {
        <form
          className="mt-5 flex flex-col gap-2 border-t border-hairline pt-4"
          onSubmit={(event) => {
            event.preventDefault();
            setPassword.mutate(password, {
              onSuccess: () => {
                setPasswordValue("");
                toast(t("people.toasts.passwordSet"), "success");
              },
            });
          }}
        >
          <Field
            label={t("people.detail.setPassword")}
            hint={t("people.detail.setPasswordHint")}
            error={setPassword.isError && errorText(setPassword.error)}
          >
            {(id) => (
              <div className="flex gap-2">
                <TextInput
                  id={id}
                  type="password"
                  autoComplete="new-password"
                  minLength={10}
                  required
                  value={password}
                  onChange={(event) => setPasswordValue(event.target.value)}
                />
                <Button type="submit" busy={setPassword.isPending}>
                  {t("common.save")}
                </Button>
              </div>
            )}
          </Field>
        </form>
      }
    </Card>
  );
}

/** What protects the login, and a way out for someone who lost their second factor. */
function SecurityInfo({ person, isMe }: { person: Person; isMe: boolean }) {
  const { t } = useT();
  const errorText = useErrorText();
  const reset = useResetSecondFactors(person.login);
  const externalForwarding = useSetExternalForwarding(person.login);
  const [asking, setAsking] = useState(false);
  const security = person.security;
  if (!security) return null;
  // A service never signs in to the portal, so its way in is the app password list instead.
  const service = person.role === "service";
  const methods = [
    security.totp && t("people.security.totp"),
    security.passkeys > 0 && t("people.security.passkeys", { count: security.passkeys }),
  ].filter(Boolean);

  return (
    <Card title={t(service ? "people.forwarding.title" : "people.security.title")}>
      <div className="flex flex-col gap-3">
        {!service && (
          <p className="flex items-start gap-2 text-sm">
            {security.secondFactor ? (
              <Icon icon={ICONS.securityCheck} className="mt-0.5 size-4 shrink-0 text-success-ink" aria-hidden />
            ) : (
              <Icon icon={ICONS.securityOff} className="mt-0.5 size-4 shrink-0 text-muted" aria-hidden />
            )}
            <span>
              {security.secondFactor
                ? t("people.security.on", { methods: methods.join(", ") })
                : t("people.security.off")}
            </span>
          </p>
        )}
        {!service && (
          <p className="text-[13px] text-muted">
            {t("people.security.appPasswords", { count: security.appPasswords })}
            {security.appPasswordsRequired && ` · ${t("people.security.appsOnly")}`}
          </p>
        )}
        {security.secondFactor && !isMe && (
          <div className="flex flex-col items-start gap-2 border-t border-hairline pt-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
            <p className="min-w-0 flex-1 text-[13px] text-muted">{t("people.security.resetHint")}</p>
            <Button icon={ICONS.securityOff} onClick={() => setAsking(true)}>
              {t("people.security.reset")}
            </Button>
          </div>
        )}
        {person.forwarding && (
          <div className="flex flex-col gap-2 border-t border-hairline pt-3">
            <Toggle
              checked={!person.forwarding.externalBlocked}
              onChange={(allowed) =>
                externalForwarding.mutate(!allowed, { onError: (error) => toast(errorText(error), "error") })
              }
              label={t("people.forwarding.allowExternal")}
              description={
                person.forwarding.targets > 0
                  ? t("people.forwarding.targets", { count: person.forwarding.targets })
                  : t("people.forwarding.none")
              }
            />
          </div>
        )}
        {isMe && (
          <Link to="/account/security" className="self-start text-[13px] font-semibold text-accent-ink hover:underline">
            {t("people.security.yours")}
          </Link>
        )}
      </div>
      <Dialog
        open={asking}
        onClose={() => setAsking(false)}
        title={t("people.security.resetTitle", { login: person.login })}
        width="sm"
      >
        <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
          <p className="text-sm text-muted">{t("people.security.resetBody")}</p>
          {reset.isError && (
            <p role="alert" className="text-[13px] text-danger-ink">
              {errorText(reset.error)}
            </p>
          )}
          <div className="flex justify-end gap-2">
            <Button onClick={() => setAsking(false)}>{t("common.cancel")}</Button>
            <Button
              variant="danger"
              icon={ICONS.securityOff}
              busy={reset.isPending}
              onClick={() =>
                reset.mutate(undefined, {
                  onSuccess: () => {
                    toast(t("people.toasts.secondFactorsReset", { login: person.login }), "success");
                    setAsking(false);
                  },
                })
              }
            >
              {t("people.security.reset")}
            </Button>
          </div>
        </div>
      </Dialog>
    </Card>
  );
}

function PurgeDialog({ person, open, onClose }: { person: Person; open: boolean; onClose: () => void }) {
  const { t } = useT();
  const errorText = useErrorText();
  const purge = usePurgePerson(person.login);
  const [typed, setTyped] = useState("");
  const [confirmingDiscard, setConfirmingDiscard] = useState(false);
  const dirty = typed.trim() !== "";
  const requestClose = () => {
    if (dirty) setConfirmingDiscard(true);
    else onClose();
  };
  return (
    <>
      <Dialog open={open} onClose={requestClose} title={t("people.purge.title", { login: person.login })} width="sm">
        <form
          className="flex flex-col gap-4 px-6 pt-1 pb-6"
          onSubmit={(event) => {
            event.preventDefault();
            purge.mutate(typed, {
              onSuccess: () => {
                toast(t("people.toasts.purged", { login: person.login }), "success");
                onClose();
                navigate("/admin/people", { replace: true });
              },
            });
          }}
        >
          <p className="text-sm text-muted">{t("people.purge.body")}</p>
          <Field label={t("people.purge.confirm")} error={purge.isError && errorText(purge.error)}>
            {(id) => (
              <TextInput
                id={id}
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                placeholder={person.login}
                value={typed}
                onChange={(event) => setTyped(event.target.value)}
              />
            )}
          </Field>
          <div className="flex justify-end gap-2">
            <Button onClick={requestClose}>{t("common.cancel")}</Button>
            <Button
              type="submit"
              variant="danger"
              icon={ICONS.delete}
              busy={purge.isPending}
              disabled={typed.trim().toLowerCase() !== person.login}
            >
              {t("people.purge.submit")}
            </Button>
          </div>
        </form>
      </Dialog>
      <ConfirmDiscardDialog
        open={confirmingDiscard}
        onKeepEditing={() => setConfirmingDiscard(false)}
        onDiscard={() => {
          setConfirmingDiscard(false);
          setTyped("");
          onClose();
        }}
      />
    </>
  );
}

export function PersonPage({ login, session }: { login: string; session: Session }) {
  const { t, i18n } = useT();
  const query = usePerson(login);
  const [purging, setPurging] = useState(false);
  const update = useUpdatePerson(login, (changes) =>
    changes.disabled === undefined
      ? t("people.toasts.saved")
      : t(changes.disabled ? "people.toasts.disabled" : "people.toasts.enabled", { login }),
  );
  const trash = useTrashPerson(login, () => t("people.toasts.trashed", { login }));
  const restore = useRestorePerson(login, () => t("people.toasts.restored", { login }));

  if (query.isPending) return <Loading />;
  if (query.isError) return <LoadError error={query.error} onRetry={() => void query.refetch()} />;
  const person = query.data;
  const isMe = person.login === session.account.login;
  const deleted = person.status === "deleted";

  return (
    <div className="flex flex-col gap-5">
      <Link
        to="/admin/people"
        className="inline-flex items-center gap-1.5 self-start rounded-full text-[13px] font-semibold text-muted hover:text-ink"
      >
        <Icon icon={ICONS.back} className="size-4" aria-hidden />
        {t("people.detail.back")}
      </Link>

      <header className="flex flex-wrap items-center gap-4">
        <PersonAvatar person={person} size="lg" />
        <div className="min-w-0 flex-1 basis-48">
          <PageTitle className="truncate text-[22px] font-bold tracking-[-0.01em] max-[699px]:text-[28px] max-[699px]:font-extrabold">
            {person.name || person.login.split("@")[0]}
          </PageTitle>
          <p className="truncate text-sm text-muted">{person.login}</p>
        </div>
        <div className="flex flex-wrap gap-1.5">
          <StatusPill status={person.status} />
          {person.role === "admin" && <AdminPill />}
          {person.sharedMailbox ? <SharedMailboxPill /> : person.role === "service" && <ServicePill />}
        </div>
      </header>

      {person.status === "invited" && <Banner tone="pink">{t("people.detail.banner.invited")}</Banner>}
      {person.status === "disabled" && (
        <Banner
          tone="warning"
          action={
            <Button
              size="sm"
              icon={ICONS.unlocked}
              busy={update.isPending}
              onClick={() => update.mutate({ disabled: false })}
            >
              {t("people.detail.enable")}
            </Button>
          }
        >
          {t("people.detail.banner.disabled")}
        </Banner>
      )}
      {deleted && person.purgeAt && (
        <Banner
          tone="danger"
          action={
            <Button size="sm" icon={ICONS.reset} busy={restore.isPending} onClick={() => restore.mutate(undefined)}>
              {t("people.detail.restore")}
            </Button>
          }
        >
          {t("people.detail.banner.deleted", { date: formatDate(person.purgeAt, i18n.language) })}
        </Banner>
      )}

      <div className="grid gap-5 md:grid-cols-2">
        <Card title={t("people.detail.general")}>
          {deleted ? (
            // Someone in the trash can only be restored or deleted, so their settings are read-only.
            <div className="flex flex-col gap-3">
              <KeyValue label={t("people.detail.name")} value={person.name || "—"} />
              <KeyValue label={t("people.detail.admin")} value={person.role === "admin" ? "✓" : "—"} />
              <StorageLine person={person} />
            </div>
          ) : (
            <div className="flex flex-col gap-4">
              <NameField key={person.name} person={person} />
              {person.role !== "service" && (
                <Toggle
                  checked={person.role === "admin"}
                  onChange={(admin) => update.mutate({ admin })}
                  label={t("people.detail.admin")}
                  description={t("people.detail.adminHint")}
                />
              )}
              <Field label={t("people.detail.quota")}>
                {(id) => (
                  <QuotaSelect
                    id={id}
                    value={person.quotaBytes}
                    onChange={(quotaBytes) => update.mutate({ quotaBytes })}
                  />
                )}
              </Field>
              <StorageLine person={person} />
              {!isMe && !person.sharedMailbox && <Convert person={person} />}
              {!isMe && !person.sharedMailbox && <ConvertToShared person={person} />}
              {person.sharedMailbox && <EndShared person={person} />}
            </div>
          )}
        </Card>

        <Addresses person={person} editable={!deleted} />

        {!deleted && person.role === "service" && (
          <PictureCard
            endpoint={`/api/admin/people/${encodeURIComponent(person.login)}/picture`}
            title={t("pictures.service.title")}
            intro={t(person.sharedMailbox ? "pictures.shared.intro" : "pictures.service.intro")}
          />
        )}

        {!deleted && person.sharedMailbox && (
          // Starts again from what the server has whenever that changes.
          <SharedMembersCard
            key={`${person.login}:${(person.members ?? []).map((m) => `${m.login}=${m.maySend}`).join()}`}
            person={person}
          />
        )}

        {!deleted && <ProtocolCard person={person} />}

        {!deleted && person.role !== "service" && person.hasMailbox && <PersonAiCard person={person} />}

        {!deleted && <PersonMaskedPolicyCard person={person} />}

        {/* A shared mailbox is a service with members: programs get in with its app passwords. */}
        {!deleted && (person.role === "service" ? <ServiceAccess person={person} /> : <Access person={person} />)}

        {!deleted && <SecurityInfo person={person} isMe={isMe} />}

        {!deleted && person.role !== "service" && <PersonOAuthApps person={person} />}

        {!isMe && (
          <Card title={t("people.detail.danger")}>
            <div className="flex flex-col gap-4">
              {!deleted && (
                <>
                  <div className="flex flex-col items-start gap-2 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
                    <p className="min-w-0 flex-1 text-[13px] text-muted">{t("people.detail.disableHint")}</p>
                    {person.status === "disabled" ? (
                      <Button icon={ICONS.unlocked} onClick={() => update.mutate({ disabled: false })}>
                        {t("people.detail.enable")}
                      </Button>
                    ) : (
                      <Button icon={ICONS.locked} onClick={() => update.mutate({ disabled: true })}>
                        {t("people.detail.disable")}
                      </Button>
                    )}
                  </div>
                  <div className="flex flex-col items-start gap-2 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
                    <p className="min-w-0 flex-1 text-[13px] text-muted">{t("people.detail.trashHint")}</p>
                    <Button
                      variant="danger"
                      icon={ICONS.delete}
                      busy={trash.isPending}
                      onClick={() => trash.mutate(undefined)}
                    >
                      {t("people.detail.trash")}
                    </Button>
                  </div>
                </>
              )}
              <div className="flex justify-end">
                <button
                  type="button"
                  className="rounded-full px-2 py-1 text-[13px] font-semibold text-danger-ink hover:underline"
                  onClick={() => setPurging(true)}
                >
                  {t("people.detail.purge")}
                </button>
              </div>
            </div>
          </Card>
        )}
      </div>
      <PurgeDialog key={String(purging)} person={person} open={purging} onClose={() => setPurging(false)} />
    </div>
  );
}
