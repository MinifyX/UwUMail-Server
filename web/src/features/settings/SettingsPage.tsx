import { Button, Field, Segmented, Select, TextInput, Toggle, Card, ICONS, Icon, SettingRow } from "@uwusuite/design";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { LANGUAGE_NAMES, LANGUAGES, useT } from "@/i18n";
import { api, type SettingsView, type SettingValue } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { Link } from "@/lib/router";
import { toast } from "@/state/toasts";

type Draft = Record<string, unknown>;
const MB = 1024 * 1024;

export function LockedHint() {
  const { t } = useT();
  return (
    <span className="flex items-center gap-1 text-[12px] text-muted">
      <Icon icon={ICONS.locked} className="size-3" aria-hidden />
      {t("settings.locked")}
    </span>
  );
}

/** A section of settings with its own draft and save button. */
export function Section({
  title,
  intro,
  view,
  keys,
  children,
  onSaved,
  canSave,
}: {
  title: string;
  intro: string;
  view: SettingsView;
  keys: string[];
  children: (form: Form) => ReactNode;
  onSaved?: () => void;
  /** Whether the changes may be saved as they are; the server checks again either way. */
  canSave?: (form: Form) => boolean;
}) {
  const { t } = useT();
  const queryClient = useQueryClient();
  const errorText = useErrorText();
  const [draft, setDraft] = useState<Draft>({});
  const byKey = Object.fromEntries(view.settings.map((setting) => [setting.key, setting]));
  const save = useMutation({
    mutationFn: (changes: Draft) => api<SettingsView>("/api/admin/settings", { method: "PATCH", body: { changes } }),
    onSuccess: (next) => {
      queryClient.setQueryData(["admin", "settings"], next);
      void queryClient.invalidateQueries({ queryKey: ["admin", "audit"] });
      void queryClient.invalidateQueries({ queryKey: ["admin", "domains"] });
      setDraft({});
      toast(t("settings.saved"), "success");
      onSaved?.();
    },
    onError: (error) => toast(errorText(error), "error"),
  });

  const changes = Object.fromEntries(
    Object.entries(draft).filter(([key, value]) => {
      if (!keys.includes(key) || value === undefined) return false;
      // Secrets never come back: typing one sets it, null removes a stored one.
      if (
        key.endsWith("password") ||
        key.endsWith("_key") ||
        key.endsWith("token") ||
        key.endsWith("secret") ||
        key === "egress.proxy"
      )
        return (typeof value === "string" && value !== "") || (value === null && byKey[key]?.set);
      return JSON.stringify(value) !== JSON.stringify(byKey[key]?.value);
    }),
  );
  const dirty = Object.keys(changes).length > 0;
  const form: Form = {
    setting: (key) => byKey[key],
    value: (key) => (key in draft ? draft[key] : byKey[key]?.value),
    locked: (key) => byKey[key]?.source === "file",
    set: (key, value) => setDraft((current) => ({ ...current, [key]: value })),
    pending: changes,
  };

  return (
    <Card title={title}>
      <div className="flex flex-col gap-4">
        <p className="-mt-1 text-[13px] text-muted">{intro}</p>
        {children(form)}
        <div className="flex justify-end">
          <Button
            variant="primary"
            disabled={!dirty || (canSave ? !canSave(form) : false)}
            busy={save.isPending}
            onClick={() => save.mutate(changes)}
          >
            {t("settings.save")}
          </Button>
        </div>
      </div>
    </Card>
  );
}

export interface Form {
  setting: (key: string) => SettingValue | undefined;
  value: (key: string) => unknown;
  locked: (key: string) => boolean;
  set: (key: string, value: unknown) => void;
  /** The changes not saved yet, the way they would be sent. */
  pending: Draft;
}

export function ChoiceField<T extends string>({
  form,
  settingKey,
  label,
  hint,
  options,
  segmented,
}: {
  form: Form;
  settingKey: string;
  label: string;
  hint?: string;
  options: { value: T; label: string }[];
  segmented?: boolean;
}) {
  const locked = form.locked(settingKey);
  const value = String(form.value(settingKey) ?? "") as T;
  // The package row brings a hairline and padding; here the column gap spaces the rows.
  return (
    <SettingRow
      className="border-b-0 pt-0 pb-0"
      stack={segmented}
      label={label}
      description={locked ? <LockedHint /> : hint}
    >
      {({ id, describedBy }) =>
        segmented && !locked ? (
          <Segmented<T>
            // Long labels in some languages: whole choices wrap onto a second row on a phone.
            className="w-full max-sm:flex-wrap max-sm:rounded-[20px] sm:w-auto"
            label={label}
            describedBy={describedBy}
            value={value}
            onChange={(next) => form.set(settingKey, next)}
            options={options}
          />
        ) : (
          <Select
            id={id}
            aria-describedby={describedBy}
            className="w-full sm:w-64"
            value={value}
            disabled={locked}
            onChange={(event) => form.set(settingKey, event.target.value)}
          >
            {options.map((option) => (
              <option key={option.value} value={option.value}>
                {option.label}
              </option>
            ))}
          </Select>
        )
      }
    </SettingRow>
  );
}

export function ToggleField({
  form,
  settingKey,
  label,
  hint,
}: {
  form: Form;
  settingKey: string;
  label: string;
  hint: string;
}) {
  const locked = form.locked(settingKey);
  return (
    <div className={locked ? "pointer-events-none opacity-60" : undefined}>
      <Toggle
        checked={Boolean(form.value(settingKey))}
        onChange={(checked) => form.set(settingKey, checked)}
        label={label}
        description={locked ? <LockedHint /> : hint}
      />
    </div>
  );
}

export function NumberField({
  form,
  settingKey,
  label,
  hint,
  scale = 1,
}: {
  form: Form;
  settingKey: string;
  label: string;
  hint?: string;
  scale?: number;
}) {
  const locked = form.locked(settingKey);
  const raw = form.value(settingKey);
  const shown = typeof raw === "number" ? Math.round(raw / scale) : "";
  return (
    <Field label={label} hint={locked ? <LockedHint /> : hint}>
      {(id) => (
        <TextInput
          id={id}
          type="number"
          inputMode="numeric"
          disabled={locked}
          value={shown}
          onChange={(event) =>
            form.set(settingKey, event.target.value === "" ? null : Math.round(Number(event.target.value) * scale))
          }
        />
      )}
    </Field>
  );
}

/** A number with decimals, e.g. a spam score. Empty means the setting's default. */
function DecimalField({
  form,
  settingKey,
  label,
  hint,
  placeholder,
}: {
  form: Form;
  settingKey: string;
  label: string;
  hint?: string;
  placeholder?: string;
}) {
  const locked = form.locked(settingKey);
  const raw = form.value(settingKey);
  return (
    <Field label={label} hint={locked ? <LockedHint /> : hint}>
      {(id) => (
        <TextInput
          id={id}
          type="number"
          inputMode="decimal"
          min={1}
          max={100}
          step={0.5}
          disabled={locked}
          placeholder={placeholder}
          value={typeof raw === "number" ? raw : ""}
          onChange={(event) => form.set(settingKey, event.target.value === "" ? null : Number(event.target.value))}
        />
      )}
    </Field>
  );
}

/** A password or token: never shown, only whether one is set; typing replaces it. */
export function SecretField({ form, settingKey, label }: { form: Form; settingKey: string; label: string }) {
  const { t } = useT();
  const locked = form.locked(settingKey);
  const stored = form.setting(settingKey);
  const draft = form.value(settingKey);
  return (
    <Field
      label={label}
      hint={locked ? <LockedHint /> : stored?.set && draft !== null ? t("logs.loki.secretSet") : undefined}
    >
      {(id) => (
        <div className="flex gap-2">
          <TextInput
            id={id}
            type="password"
            autoComplete="new-password"
            disabled={locked}
            placeholder={stored?.set ? "••••••••" : ""}
            value={typeof draft === "string" ? draft : ""}
            onChange={(event) => form.set(settingKey, event.target.value === "" ? undefined : event.target.value)}
          />
          {stored?.set && !locked && (
            <Button onClick={() => form.set(settingKey, null)}>{t("logs.loki.secretRemove")}</Button>
          )}
        </div>
      )}
    </Field>
  );
}

export function TextField({
  form,
  settingKey,
  label,
  hint,
  placeholder,
  keepSpaces = false,
}: {
  form: Form;
  settingKey: string;
  label: string;
  hint?: string;
  placeholder?: string;
  /** Keeps spaces while typing, for values that may have them inside, such as names or DNs. */
  keepSpaces?: boolean;
}) {
  const locked = form.locked(settingKey);
  return (
    <Field label={label} hint={locked ? <LockedHint /> : hint}>
      {(id) => (
        <TextInput
          id={id}
          disabled={locked}
          placeholder={placeholder}
          autoCapitalize="none"
          spellCheck={false}
          value={String(form.value(settingKey) ?? "")}
          onChange={(event) => {
            const typed = event.target.value;
            form.set(settingKey, typed.trim() === "" ? null : keepSpaces ? typed : typed.trim());
          }}
        />
      )}
    </Field>
  );
}

/** The admin's settings, one tab per kind; VPN & proxy has a tab of its own beside these. */
export type SettingsTab = "general" | "mail" | "apps" | "extras";

export function SettingsPage({ tab = "general" }: { tab?: SettingsTab }) {
  const { t } = useT();
  const query = useQuery({ queryKey: ["admin", "settings"], queryFn: () => api<SettingsView>("/api/admin/settings") });

  if (query.isPending) return <Loading />;
  if (query.isError) return <LoadError error={query.error} onRetry={() => void query.refetch()} />;
  const view = query.data;
  const choices = (values: string[], prefix: string) =>
    values.map((value) => ({ value, label: t(`${prefix}.${value}`) }));

  return (
    <div className="flex flex-col gap-5">
      <p className="rounded-control bg-canvas px-3 py-2 text-[13px] text-muted">
        {view.configFile ? t("settings.fileNote", { file: view.configFile }) : t("settings.envNote")}
      </p>

      {tab === "general" && (
        <>
          <Section
            title={t("settings.tone.title")}
            intro={t("settings.tone.intro")}
            view={view}
            keys={["tone.language", "tone.internal", "tone.external"]}
          >
            {(form) => (
              <>
                <ChoiceField
                  form={form}
                  settingKey="tone.language"
                  label={t("settings.tone.language")}
                  options={LANGUAGES.map((value) => ({ value, label: LANGUAGE_NAMES[value] }))}
                />
                <ChoiceField
                  form={form}
                  settingKey="tone.internal"
                  label={t("settings.tone.internal")}
                  hint={t("settings.tone.internalHint")}
                  segmented
                  options={choices(["playful", "neutral"], "settings.tone.options")}
                />
                <ChoiceField
                  form={form}
                  settingKey="tone.external"
                  label={t("settings.tone.external")}
                  hint={t("settings.tone.externalHint")}
                  segmented
                  options={choices(["neutral", "light"], "settings.tone.options")}
                />
              </>
            )}
          </Section>

          <p className="flex flex-wrap items-center gap-x-2 gap-y-1 rounded-control bg-canvas px-3 py-2 text-[13px] text-muted">
            {t("settings.spamHint")}
            <Link to="/admin/spam" className="font-semibold text-accent-ink hover:underline">
              {t("settings.spamLink")}
            </Link>
          </p>
        </>
      )}

      {tab === "mail" && (
        <>
          <Section
            title={t("settings.delivery.title")}
            intro={t("settings.delivery.intro")}
            view={view}
            keys={[
              "delivery.relay.host",
              "delivery.relay.port",
              "delivery.relay.security",
              "delivery.relay.username",
              "delivery.relay.password",
              "delivery.require_tls",
              "delivery.max_lifetime_hours",
              "smtp.allow_external_forwarding",
            ]}
          >
            {(form) => <DeliveryFields form={form} throughGateway={view.gateway.paired} />}
          </Section>

          <Section
            title={t("settings.receiving.title")}
            intro={t("settings.receiving.intro")}
            view={view}
            keys={[
              "smtp.max_message_size",
              "smtp.max_recipients",
              "smtp.max_recipients_per_hour",
              "smtp.max_recipients_per_day",
              "smtp.suspend_after_strikes",
              "smtp.suspend_after_hard_bounces",
              "smtp.strike_window_minutes",
              "smtp.suspend_minutes",
              "smtp.trusted_relays",
            ]}
          >
            {(form) => (
              <>
                <NumberField
                  form={form}
                  settingKey="smtp.max_message_size"
                  label={t("settings.receiving.maxSize")}
                  scale={MB}
                />
                <NumberField
                  form={form}
                  settingKey="smtp.max_recipients"
                  label={t("settings.receiving.maxRecipients")}
                />
                <NumberField
                  form={form}
                  settingKey="smtp.max_recipients_per_hour"
                  label={t("settings.receiving.maxPerHour")}
                  hint={t("settings.receiving.maxPerHourHint")}
                />
                <NumberField
                  form={form}
                  settingKey="smtp.max_recipients_per_day"
                  label={t("settings.receiving.maxPerDay")}
                />
                <NumberField
                  form={form}
                  settingKey="smtp.suspend_after_strikes"
                  label={t("settings.receiving.suspendStrikes")}
                  hint={t("settings.receiving.suspendStrikesHint")}
                />
                <NumberField
                  form={form}
                  settingKey="smtp.suspend_after_hard_bounces"
                  label={t("settings.receiving.suspendBounces")}
                  hint={t("settings.receiving.suspendBouncesHint")}
                />
                <NumberField
                  form={form}
                  settingKey="smtp.strike_window_minutes"
                  label={t("settings.receiving.strikeWindow")}
                />
                <NumberField
                  form={form}
                  settingKey="smtp.suspend_minutes"
                  label={t("settings.receiving.suspendMinutes")}
                />
                <Field
                  label={t("settings.receiving.trustedRelays")}
                  hint={form.locked("smtp.trusted_relays") ? <LockedHint /> : t("settings.receiving.trustedRelaysHint")}
                >
                  {(id) => (
                    <textarea
                      id={id}
                      rows={3}
                      disabled={form.locked("smtp.trusted_relays")}
                      className="w-full rounded-control border border-line bg-surface px-3.5 py-2.5 font-mono text-[13px] focus:border-accent focus:shadow-focus focus:outline-none disabled:opacity-60"
                      value={((form.value("smtp.trusted_relays") as string[] | null) ?? []).join("\n")}
                      onChange={(event) =>
                        form.set(
                          "smtp.trusted_relays",
                          event.target.value
                            .split(/\s+/)
                            .map((line) => line.trim())
                            .filter(Boolean),
                        )
                      }
                    />
                  )}
                </Field>
              </>
            )}
          </Section>
        </>
      )}

      {tab === "apps" && (
        <div className="grid gap-5 lg:grid-cols-2">
          <Section
            title={t("settings.apps.title")}
            intro={t("settings.apps.intro")}
            view={view}
            keys={["smtp.require_tls_for_auth", "smtp.reveal_client_ip"]}
          >
            {(form) => (
              <>
                <ToggleField
                  form={form}
                  settingKey="smtp.require_tls_for_auth"
                  label={t("settings.apps.requireTls")}
                  hint={t("settings.apps.requireTlsHint")}
                />
                <ToggleField
                  form={form}
                  settingKey="smtp.reveal_client_ip"
                  label={t("settings.apps.revealIp")}
                  hint={t("settings.apps.revealIpHint")}
                />
              </>
            )}
          </Section>
          <Section
            title={t("settings.webmail.title")}
            intro={t("settings.webmail.intro")}
            view={view}
            keys={["http.webmail"]}
          >
            {(form) => (
              <ToggleField
                form={form}
                settingKey="http.webmail"
                label={t("settings.webmail.enabled")}
                hint={t("settings.webmail.enabledHint")}
              />
            )}
          </Section>
        </div>
      )}

      {tab === "extras" && (
        <div className="grid gap-5 lg:grid-cols-2">
          <Section
            title={t("settings.shipments.title")}
            intro={t("settings.shipments.intro")}
            view={view}
            keys={["shipments.enabled"]}
          >
            {(form) => (
              <ToggleField
                form={form}
                settingKey="shipments.enabled"
                label={t("settings.shipments.enabled")}
                hint={t("settings.shipments.enabledHint")}
              />
            )}
          </Section>
          <Section
            title={t("settings.news.title")}
            intro={t("settings.news.intro")}
            view={view}
            keys={NEWS_SETTING_KEYS}
          >
            {(form) => <NewsFields form={form} />}
          </Section>
          <Section
            title={t("settings.parcelLookup.title")}
            intro={t("settings.parcelLookup.intro")}
            view={view}
            keys={PARCEL_LOOKUP_SETTING_KEYS}
          >
            {(form) => <ParcelLookupFields form={form} />}
          </Section>
        </div>
      )}
    </div>
  );
}

const PARCEL_LOOKUP_SETTING_KEYS = [
  "shipments.lookup.enabled",
  "shipments.lookup.dhl_key",
  "shipments.lookup.ups_client_id",
  "shipments.lookup.ups_client_secret",
  "shipments.lookup.fedex_client_id",
  "shipments.lookup.fedex_client_secret",
];

const NEWS_SETTING_KEYS = ["news.enabled", "news.min_interval_minutes", "news.max_sources", "news.allowlist"];

/** News: the switch, how often feeds may be asked for, how many each person may have, hosts inside */
function NewsFields({ form }: { form: Form }) {
  const { t } = useT();
  const allowlistLocked = form.locked("news.allowlist");
  return (
    <>
      <ToggleField
        form={form}
        settingKey="news.enabled"
        label={t("settings.news.enabled")}
        hint={t("settings.news.enabledHint")}
      />
      <div className="grid gap-4 sm:grid-cols-2">
        <NumberField
          form={form}
          settingKey="news.min_interval_minutes"
          label={t("settings.news.minInterval")}
          hint={t("settings.news.minIntervalHint")}
        />
        <NumberField
          form={form}
          settingKey="news.max_sources"
          label={t("settings.news.maxSources")}
          hint={t("settings.news.maxSourcesHint")}
        />
      </div>
      <Field
        label={t("settings.news.allowlist")}
        hint={allowlistLocked ? <LockedHint /> : t("settings.news.allowlistHint")}
      >
        {(id) => (
          <textarea
            id={id}
            rows={3}
            disabled={allowlistLocked}
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            className="w-full rounded-control border border-line bg-surface px-3.5 py-2.5 font-mono text-[13px] focus:border-accent focus:shadow-focus focus:outline-none disabled:opacity-60"
            value={((form.value("news.allowlist") as string[] | null) ?? []).join("\n")}
            onChange={(event) =>
              form.set(
                "news.allowlist",
                event.target.value
                  .split(/\s+/)
                  .map((line) => line.trim())
                  .filter(Boolean),
              )
            }
          />
        )}
      </Field>
    </>
  );
}

/** Where an admin gets the free keys for each carrier's tracking API. */
const CARRIER_PORTALS = [
  ["DHL", "https://developer.dhl.com/"],
  ["UPS", "https://developer.ups.com/"],
  ["FedEx", "https://developer.fedex.com/"],
] as const;

/** Asking the carriers about parcel numbers: the switch, a key per carrier */
function ParcelLookupFields({ form }: { form: Form }) {
  const { t } = useT();
  return (
    <>
      <ToggleField
        form={form}
        settingKey="shipments.lookup.enabled"
        label={t("settings.parcelLookup.enabled")}
        hint={t("settings.parcelLookup.enabledHint")}
      />
      {Boolean(form.value("shipments.lookup.enabled")) && (
        <>
          <p className="text-sm text-muted">
            {t("settings.parcelLookup.keysIntro")}{" "}
            {CARRIER_PORTALS.map(([name, url], index) => (
              <span key={name}>
                {index > 0 && " · "}
                <a
                  className="font-semibold text-accent-ink underline"
                  href={url}
                  target="_blank"
                  rel="noreferrer noopener"
                >
                  {name}
                </a>
              </span>
            ))}
          </p>
          <SecretField form={form} settingKey="shipments.lookup.dhl_key" label={t("settings.parcelLookup.dhlKey")} />
          <div className="grid gap-4 sm:grid-cols-2">
            <TextField
              form={form}
              settingKey="shipments.lookup.ups_client_id"
              label={t("settings.parcelLookup.upsClientId")}
            />
            <SecretField
              form={form}
              settingKey="shipments.lookup.ups_client_secret"
              label={t("settings.parcelLookup.upsClientSecret")}
            />
            <TextField
              form={form}
              settingKey="shipments.lookup.fedex_client_id"
              label={t("settings.parcelLookup.fedexClientId")}
            />
            <SecretField
              form={form}
              settingKey="shipments.lookup.fedex_client_secret"
              label={t("settings.parcelLookup.fedexClientSecret")}
            />
          </div>
        </>
      )}
    </>
  );
}

/** Every setting on the spam filter page. */
export const SPAM_LOG_SETTING_KEYS = ["spam.log.enabled", "spam.log.clean_subjects", "spam.log.retention_days"];

/** The spam history: kept at all, for how long, and whether mail that arrived keeps its subject. */
export function SpamLogFields({ form }: { form: Form }) {
  const { t } = useT();
  const enabled = Boolean(form.value("spam.log.enabled"));
  return (
    <>
      <ToggleField
        form={form}
        settingKey="spam.log.enabled"
        label={t("settings.spamLog.enabled")}
        hint={t("settings.spamLog.enabledHint")}
      />
      {enabled && (
        <>
          <ToggleField
            form={form}
            settingKey="spam.log.clean_subjects"
            label={t("settings.spamLog.cleanSubjects")}
            hint={t("settings.spamLog.cleanSubjectsHint")}
          />
          <div className="grid gap-4 sm:grid-cols-2">
            <NumberField form={form} settingKey="spam.log.retention_days" label={t("settings.spamLog.retentionDays")} />
          </div>
        </>
      )}
    </>
  );
}

export const ANTIVIRUS_SETTING_KEYS = [
  "spam.antivirus.enabled",
  "spam.antivirus.address",
  "spam.antivirus.timeout_secs",
  "spam.antivirus.max_size",
];

/** The virus scanner: the switch for everyone, where it listens and its limits in Pro mode. */
export function AntivirusFields({ form }: { form: Form }) {
  const { t } = useT();
  const enabled = Boolean(form.value("spam.antivirus.enabled"));
  return (
    <>
      <ToggleField
        form={form}
        settingKey="spam.antivirus.enabled"
        label={t("settings.antivirus.enabled")}
        hint={t("settings.antivirus.enabledHint")}
      />
      {enabled && (
        <>
          <TextField
            form={form}
            settingKey="spam.antivirus.address"
            label={t("settings.antivirus.address")}
            hint={t("settings.antivirus.addressHint")}
          />
          {
            <div className="grid gap-4 sm:grid-cols-2">
              <NumberField
                form={form}
                settingKey="spam.antivirus.timeout_secs"
                label={t("settings.antivirus.timeout")}
                hint={t("settings.antivirus.timeoutHint")}
              />
              <NumberField
                form={form}
                settingKey="spam.antivirus.max_size"
                label={t("settings.antivirus.maxSize")}
                hint={t("settings.antivirus.maxSizeHint")}
                scale={MB}
              />
            </div>
          }
        </>
      )}
    </>
  );
}

export const SPAM_SETTING_KEYS = [
  "spam.enabled",
  "spam.blocklists",
  "spam.uri_blocklists",
  "spam.bayes",
  "spam.junk_score",
  "spam.greylist_score",
  "spam.greylist_delay_secs",
  "spam.greylist_hold",
  "spam.reject_score",
  "spam.traps",
  "smtp.verify_senders",
  "smtp.enforce_dmarc_reject",
];

/** The spam filter: switches for everyone; the numbers behind it and the sender checks in Pro mode. */
export function SpamFields({ form }: { form: Form }) {
  const { t } = useT();
  const enabled = Boolean(form.value("spam.enabled"));
  return (
    <>
      <ToggleField
        form={form}
        settingKey="spam.enabled"
        label={t("settings.spam.enabled")}
        hint={t("settings.spam.enabledHint")}
      />
      {enabled && (
        <ToggleField
          form={form}
          settingKey="spam.blocklists"
          label={t("settings.spam.blocklists")}
          hint={t("settings.spam.blocklistsHint")}
        />
      )}
      {enabled && (
        <ToggleField
          form={form}
          settingKey="spam.uri_blocklists"
          label={t("settings.spam.uriBlocklists")}
          hint={t("settings.spam.uriBlocklistsHint")}
        />
      )}
      {enabled && (
        <ToggleField
          form={form}
          settingKey="spam.bayes"
          label={t("settings.spam.bayes")}
          hint={t("settings.spam.bayesHint")}
        />
      )}
      {enabled && (
        <div className="grid gap-4 sm:grid-cols-2">
          <DecimalField
            form={form}
            settingKey="spam.junk_score"
            label={t("settings.spam.junkScore")}
            hint={t("settings.spam.junkScoreHint")}
          />
          <DecimalField
            form={form}
            settingKey="spam.greylist_score"
            label={t("settings.spam.greylistScore")}
            hint={t("settings.spam.greylistScoreHint")}
          />
          <NumberField
            form={form}
            settingKey="spam.greylist_delay_secs"
            label={t("settings.spam.greylistDelay")}
            hint={t("settings.spam.greylistDelayHint")}
            scale={60}
          />
          <DecimalField
            form={form}
            settingKey="spam.reject_score"
            label={t("settings.spam.rejectScore")}
            hint={t("settings.spam.rejectScoreHint")}
            placeholder={t("settings.spam.rejectScoreOff")}
          />
          <Field
            label={t("settings.spam.traps")}
            hint={form.locked("spam.traps") ? <LockedHint /> : t("settings.spam.trapsHint")}
          >
            {(id) => (
              <textarea
                id={id}
                rows={2}
                disabled={form.locked("spam.traps")}
                className="w-full rounded-control border border-line bg-surface px-3.5 py-2.5 font-mono text-[13px] focus:border-accent focus:shadow-focus focus:outline-none disabled:opacity-60"
                value={((form.value("spam.traps") as string[] | null) ?? []).join("\n")}
                onChange={(event) =>
                  form.set(
                    "spam.traps",
                    event.target.value
                      .split(/\s+/)
                      .map((line) => line.trim())
                      .filter(Boolean),
                  )
                }
              />
            )}
          </Field>
        </div>
      )}
      {enabled && (
        <ToggleField
          form={form}
          settingKey="spam.greylist_hold"
          label={t("settings.spam.greylistHold")}
          hint={t("settings.spam.greylistHoldHint")}
        />
      )}
      {
        <>
          <ToggleField
            form={form}
            settingKey="smtp.verify_senders"
            label={t("settings.receiving.verifySenders")}
            hint={t("settings.receiving.verifySendersHint")}
          />
          <ToggleField
            form={form}
            settingKey="smtp.enforce_dmarc_reject"
            label={t("settings.receiving.enforceDmarc")}
            hint={t("settings.receiving.enforceDmarcHint")}
          />
        </>
      }
    </>
  );
}

/** Sending settings; `relayOnly` shows just the relay fields, for the setup assistant. */
export function DeliveryFields({
  form,
  relayOnly = false,
  throughGateway = false,
}: {
  form: Form;
  relayOnly?: boolean;
  /** Mail leaves through a paired UwUMail Gateway, whatever the route below says. */
  throughGateway?: boolean;
}) {
  const { t } = useT();
  const hostLocked = form.locked("delivery.relay.host");
  const [relayMode, setRelayMode] = useState(relayOnly || Boolean(form.setting("delivery.relay.host")?.value));
  const password = form.setting("delivery.relay.password");
  const passwordDraft = form.value("delivery.relay.password");

  return (
    <>
      {/* The gateway sits below the route: from the moment it is paired, everything leaves through
          it, direct or by relay. Without this line the page reads "Direct" and invites a change
          that would not do what it looks like. */}
      {throughGateway && !relayOnly && (
        <p className="flex flex-wrap items-center gap-x-2 gap-y-1 rounded-control bg-accent-tint/50 px-3 py-2 text-[13px]">
          {t("settings.delivery.gatewayNote")}
          <Link to="/admin/settings/vpn" className="font-semibold text-accent-ink hover:underline">
            {t("settings.delivery.gatewayLink")}
          </Link>
        </p>
      )}
      {!relayOnly && (
        <>
          <Field label={t("settings.delivery.mode")} hint={hostLocked ? <LockedHint /> : undefined}>
            {() =>
              hostLocked ? (
                <p className="text-sm font-semibold">{t("settings.delivery.relay")}</p>
              ) : (
                <Segmented<"direct" | "relay">
                  label={t("settings.delivery.mode")}
                  value={relayMode ? "relay" : "direct"}
                  onChange={(mode) => {
                    setRelayMode(mode === "relay");
                    if (mode === "direct") form.set("delivery.relay.host", null);
                  }}
                  options={[
                    { value: "direct", label: t("settings.delivery.direct") },
                    { value: "relay", label: t("settings.delivery.relay") },
                  ]}
                />
              )
            }
          </Field>
          <p className="-mt-2 text-[13px] text-muted">
            {relayMode || hostLocked
              ? t("settings.delivery.relayHint")
              : throughGateway
                ? t("settings.delivery.directViaGatewayHint")
                : t("settings.delivery.directHint")}
          </p>
        </>
      )}
      {(relayMode || hostLocked) && (
        <div className="grid gap-4 sm:grid-cols-2">
          <TextField form={form} settingKey="delivery.relay.host" label={t("settings.delivery.host")} />
          <NumberField form={form} settingKey="delivery.relay.port" label={t("settings.delivery.port")} />
          <ChoiceField
            form={form}
            settingKey="delivery.relay.security"
            label={t("settings.delivery.security")}
            options={["starttls", "tls", "none"].map((value) => ({
              value,
              label: t(`settings.delivery.securityOptions.${value}`),
            }))}
          />
          <TextField form={form} settingKey="delivery.relay.username" label={t("settings.delivery.username")} />
          <Field
            label={t("settings.delivery.password")}
            hint={
              form.locked("delivery.relay.password") ? (
                <LockedHint />
              ) : password?.set && passwordDraft !== null ? (
                t("settings.delivery.passwordSet")
              ) : undefined
            }
          >
            {(id) => (
              <div className="flex gap-2">
                <TextInput
                  id={id}
                  type="password"
                  autoComplete="new-password"
                  disabled={form.locked("delivery.relay.password")}
                  placeholder={password?.set ? "••••••••" : ""}
                  value={typeof passwordDraft === "string" ? passwordDraft : ""}
                  onChange={(event) =>
                    form.set("delivery.relay.password", event.target.value === "" ? undefined : event.target.value)
                  }
                />
                {password?.set && !form.locked("delivery.relay.password") && (
                  <Button onClick={() => form.set("delivery.relay.password", null)}>
                    {t("settings.delivery.passwordRemove")}
                  </Button>
                )}
              </div>
            )}
          </Field>
        </div>
      )}
      {!relayOnly && (
        <>
          <ToggleField
            form={form}
            settingKey="delivery.require_tls"
            label={t("settings.delivery.requireTls")}
            hint={t("settings.delivery.requireTlsHint")}
          />
          <ToggleField
            form={form}
            settingKey="smtp.allow_external_forwarding"
            label={t("settings.delivery.allowForwarding")}
            hint={t("settings.delivery.allowForwardingHint")}
          />
          {
            <NumberField
              form={form}
              settingKey="delivery.max_lifetime_hours"
              label={t("settings.delivery.lifetime")}
              hint={t("settings.delivery.lifetimeHint")}
            />
          }
        </>
      )}
    </>
  );
}
