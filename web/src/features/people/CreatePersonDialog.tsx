import { Button, IconButton, Field, Select, TextInput, Toggle, Pill, ICONS, Dialog } from "@uwusuite/design";
import { useEffect, useId, useState, type FormEvent } from "react";
import { NyuScene } from "@/components/nyu/scenes";
import { ConfirmDiscardDialog } from "@/components/ui/ConfirmDiscardDialog";
import { DialogFooter, useDialogFooter } from "@/components/ui/DialogFooter";
import { useT } from "@/i18n";
import { absoluteUrl, type PasswordLinkCreated } from "@/lib/api";
import { SecretBox } from "@/features/security/SecurityBits";
import { useErrorText } from "@/lib/errors";
import { formatDateTime } from "@/lib/format";
import { navigate } from "@/lib/router";
import { toast } from "@/state/toasts";
import { useCreatePerson, useMailDomains, type PersonCreated } from "./queries";

const GB = 1024 ** 3;
export const QUOTA_CHOICES = [0, 1, 2, 5, 10, 25, 50].map((gigabytes) => gigabytes * GB);

export function QuotaSelect({ id, value, onChange }: { id: string; value: number; onChange: (bytes: number) => void }) {
  const { t } = useT();
  const choices = QUOTA_CHOICES.includes(value) ? QUOTA_CHOICES : [...QUOTA_CHOICES, value].sort((a, b) => a - b);
  return (
    <Select id={id} value={String(value)} onChange={(event) => onChange(Number(event.target.value))}>
      {choices.map((bytes) => (
        <option key={bytes} value={bytes}>
          {bytes === 0
            ? t("people.create.unlimited")
            : t("people.create.gigabytes", { count: Math.round((bytes / GB) * 10) / 10 })}
        </option>
      ))}
    </Select>
  );
}

/** Shows an invitation or reset link with a copy button. */
export function LinkBox({ link }: { link: PasswordLinkCreated }) {
  const { t, i18n } = useT();
  const [copied, setCopied] = useState(false);
  const url = absoluteUrl(link.path);
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center gap-2 rounded-control border border-line bg-canvas p-1.5 pl-3">
        <code className="min-w-0 flex-1 truncate text-[13px] select-all">{url}</code>
        <Button
          size="sm"
          variant="primary"
          icon={copied ? ICONS.done : ICONS.copy}
          onClick={() => {
            void navigator.clipboard?.writeText(url).then(() => {
              setCopied(true);
              toast(t("people.toasts.linkCopied"), "success");
            });
          }}
        >
          {t("people.invite.copy")}
        </Button>
      </div>
      <p className="text-[12px] text-muted">
        {t("people.detail.linkValid", { date: formatDateTime(link.expiresAt, i18n.language) })}
      </p>
    </div>
  );
}

export function CreatePersonDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [dirty, setDirty] = useState(false);
  const [confirmingDiscard, setConfirmingDiscard] = useState(false);
  const { footer, slot } = useDialogFooter();

  const requestClose = () => {
    if (dirty) setConfirmingDiscard(true);
    else onClose();
  };

  // The dialog only renders its content while open, so every opening starts with an empty form.
  return (
    <>
      <Dialog open={open} onClose={requestClose} width="sm" labelledBy="create-person-title" footer={footer}>
        <CreatePerson onClose={onClose} onCancel={requestClose} onDirtyChange={setDirty} footerSlot={slot} />
      </Dialog>
      <ConfirmDiscardDialog
        open={confirmingDiscard}
        onKeepEditing={() => setConfirmingDiscard(false)}
        onDiscard={() => {
          setConfirmingDiscard(false);
          onClose();
        }}
      />
    </>
  );
}

function CreatePerson({
  onClose,
  onCancel,
  onDirtyChange,
  footerSlot,
}: {
  onClose: () => void;
  onCancel: () => void;
  onDirtyChange: (dirty: boolean) => void;
  footerSlot: HTMLElement | null;
}) {
  const { t } = useT();
  const formId = useId();
  const domains = useMailDomains();
  const create = useCreatePerson();
  const errorText = useErrorText();

  const [service, setService] = useState(false);
  const [name, setName] = useState("");
  const [localPart, setLocalPart] = useState("");
  const [domain, setDomain] = useState("");
  const [admin, setAdmin] = useState(false);
  const [quota, setQuota] = useState(0);
  const [ownPassword, setOwnPassword] = useState(false);
  const [password, setPassword] = useState("");
  // A service has no way in at all until it gets one, so this starts switched on.
  const [makePassword, setMakePassword] = useState(true);
  const [created, setCreated] = useState<PersonCreated | null>(null);

  const chosenDomain = domain || domains.data?.[0]?.name || "";
  // Once the account exists there is nothing left to lose, so only the untouched form counts.
  const dirty =
    !created && Boolean(service || name.trim() || localPart.trim() || admin || quota || ownPassword || password);
  useEffect(() => {
    onDirtyChange(dirty);
    return () => onDirtyChange(false);
  }, [dirty, onDirtyChange]);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    create.mutate(
      {
        address: `${localPart.trim()}@${chosenDomain}`,
        name: name.trim(),
        admin: !service && admin,
        service,
        makePassword: service && makePassword,
        quotaBytes: quota,
        password: !service && ownPassword ? password : undefined,
      },
      {
        onSuccess: (result) => {
          // An invitation link or a fresh secret is shown once; otherwise straight to the account.
          if (result.link || result.access) {
            setCreated(result);
          } else {
            onClose();
            navigate(`/admin/people/${encodeURIComponent(result.person.login)}`);
          }
        },
      },
    );
  };

  const personName = created ? created.person.name || created.person.login : "";
  const openCreated = () => {
    onClose();
    if (created) navigate(`/admin/people/${encodeURIComponent(created.person.login)}`);
  };

  return (
    <>
      {created?.access ? (
        <div className="flex flex-col items-center gap-3 px-6 pt-6 pb-6 text-center">
          <NyuScene name="done" className="h-auto w-[180px]" />
          <h2 id="create-person-title" className="text-lg font-bold">
            {t("people.created.title", { name: personName })}
          </h2>
          <p className="text-[13px] text-muted">{t("people.created.body")}</p>
          <div className="w-full text-left">
            <SecretBox login={created.person.login} secret={created.access.secret} />
          </div>
          <DialogFooter slot={footerSlot}>
            <Button onClick={openCreated}>{t("people.invite.open")}</Button>
            <Button variant="primary" onClick={onClose}>
              {t("common.done")}
            </Button>
          </DialogFooter>
        </div>
      ) : created?.link ? (
        <div className="flex flex-col items-center gap-3 px-6 pt-6 pb-6 text-center">
          <NyuScene name="done" className="h-auto w-[180px]" />
          <h2 id="create-person-title" className="text-lg font-bold">
            {t("people.invite.title", { name: personName })}
          </h2>
          <p className="text-[13px] text-muted">{t("people.invite.body", { name: personName })}</p>
          <div className="w-full text-left">
            <LinkBox link={created.link} />
          </div>
          <DialogFooter slot={footerSlot}>
            <Button onClick={openCreated}>{t("people.invite.open")}</Button>
            <Button variant="primary" onClick={onClose}>
              {t("common.done")}
            </Button>
          </DialogFooter>
        </div>
      ) : (
        <form id={formId} className="flex flex-col gap-4 px-6 pt-5 pb-6" onSubmit={submit}>
          <header className="flex items-center justify-between gap-4">
            <h2 id="create-person-title" className="text-lg font-bold">
              {t("people.create.title")}
            </h2>
            <IconButton icon={ICONS.close} label={t("common.close")} onClick={onCancel} />
          </header>
          {domains.data?.length === 0 && (
            <p className="rounded-control bg-warning-tint px-3 py-2.5 text-[13px] text-warning-ink">
              {t("people.create.noDomains")}
            </p>
          )}
          <Field
            label={t("people.create.kind")}
            hint={t(service ? "people.create.kindServiceHint" : "people.create.kindPersonHint")}
          >
            {() => (
              <div className="flex gap-2">
                <Pill active={!service} onClick={() => setService(false)}>
                  {t("people.create.kindPerson")}
                </Pill>
                <Pill active={service} onClick={() => setService(true)}>
                  {t("people.create.kindService")}
                </Pill>
              </div>
            )}
          </Field>
          <Field label={t("people.create.name")}>
            {(id) => (
              <TextInput
                id={id}
                autoFocus
                placeholder={t(service ? "people.create.namePlaceholderService" : "people.create.namePlaceholder")}
                value={name}
                onChange={(event) => setName(event.target.value)}
              />
            )}
          </Field>
          <Field label={t("people.create.address")}>
            {(id) => (
              <div className="flex flex-wrap items-center gap-2">
                <TextInput
                  id={id}
                  className="min-w-0 flex-1 basis-32"
                  required
                  aria-label={t("people.create.localPart")}
                  autoComplete="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  value={localPart}
                  onChange={(event) => setLocalPart(event.target.value.replace(/[@\s]/g, ""))}
                />
                {/* The @ stays with the domain when the row wraps on a phone. */}
                <span className="flex min-w-0 flex-1 basis-40 items-center gap-2">
                  <span className="text-muted">@</span>
                  {(domains.data?.length ?? 0) > 1 ? (
                    <Select
                      aria-label={t("people.create.domain")}
                      className="min-w-0 flex-1"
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
                    <span className="shrink-0 text-sm font-semibold">{chosenDomain}</span>
                  )}
                </span>
              </div>
            )}
          </Field>
          <Field label={t("people.create.quota")}>
            {(id) => <QuotaSelect id={id} value={quota} onChange={setQuota} />}
          </Field>
          {service ? (
            <Toggle
              checked={makePassword}
              onChange={setMakePassword}
              label={t("people.create.makePassword")}
              description={t("people.create.makePasswordHint")}
            />
          ) : (
            <>
              <Toggle
                checked={admin}
                onChange={setAdmin}
                label={t("people.create.admin")}
                description={t("people.create.adminHint")}
              />
              <Toggle
                checked={ownPassword}
                onChange={setOwnPassword}
                label={t("people.create.ownPassword")}
                description={t("people.create.ownPasswordHint")}
              />
              {ownPassword && (
                <Field label={t("people.create.password")}>
                  {(id) => (
                    <TextInput
                      id={id}
                      type="password"
                      autoComplete="new-password"
                      required
                      minLength={10}
                      value={password}
                      onChange={(event) => setPassword(event.target.value)}
                    />
                  )}
                </Field>
              )}
            </>
          )}
          {create.isError && (
            <p role="alert" className="text-[13px] text-danger-ink">
              {errorText(create.error)}
            </p>
          )}
          <DialogFooter slot={footerSlot}>
            <Button onClick={onCancel}>{t("common.cancel")}</Button>
            <Button type="submit" form={formId} variant="primary" busy={create.isPending} disabled={!chosenDomain}>
              {t("people.create.submit")}
            </Button>
          </DialogFooter>
        </form>
      )}
    </>
  );
}
