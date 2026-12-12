import { NyuScene } from "@/components/nyu/scenes";
import { Button, IconButton, Field, Segmented, TextInput, EmptyState, ICONS, Icon, Dialog } from "@uwusuite/design";
import { useEffect, useState, type FormEvent } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { ConfirmDiscardDialog } from "@/components/ui/ConfirmDiscardDialog";
import { useT } from "@/i18n";
import type { DomainKind } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { Link, navigate } from "@/lib/router";
import { toast } from "@/state/toasts";
import { useDomains } from "@/features/people/queries";
import { DnsStatusPill } from "./DnsBits";
import { MaskedOnlyPill } from "./MaskedCards";
import { useCreateDomain } from "./queries";

export const domainUrl = (name: string) => `/admin/domains/${encodeURIComponent(name)}`;

function CreateDomain({
  onClose,
  onCancel,
  onDirtyChange,
}: {
  onClose: () => void;
  onCancel: () => void;
  onDirtyChange: (dirty: boolean) => void;
}) {
  const { t } = useT();
  const errorText = useErrorText();
  const create = useCreateDomain();
  const [name, setName] = useState("");
  const [kind, setKind] = useState<DomainKind>("mail");

  const dirty = name.trim() !== "" || kind !== "mail";
  useEffect(() => {
    onDirtyChange(dirty);
    return () => onDirtyChange(false);
  }, [dirty, onDirtyChange]);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    create.mutate(
      { name: name.trim(), kind },
      {
        onSuccess: (detail) => {
          toast(t("domains.toasts.created", { domain: detail.name }), "success");
          onClose();
          navigate(domainUrl(detail.name));
        },
      },
    );
  };

  return (
    <form className="flex flex-col gap-4 px-6 pt-5 pb-6" onSubmit={submit}>
      <header className="flex items-center justify-between gap-4">
        <h2 id="create-domain-title" className="text-lg font-bold">
          {t("domains.create.title")}
        </h2>
        <IconButton icon={ICONS.close} label={t("common.close")} onClick={onCancel} />
      </header>
      <Field
        label={t("domains.create.name")}
        hint={t("domains.create.hint")}
        error={create.isError && errorText(create.error)}
      >
        {(id) => (
          <TextInput
            id={id}
            autoFocus
            required
            autoCapitalize="none"
            spellCheck={false}
            placeholder={t("domains.create.placeholder")}
            value={name}
            onChange={(event) => setName(event.target.value.replace(/\s/g, ""))}
          />
        )}
      </Field>
      <div className="flex flex-col gap-2">
        <Segmented
          className="w-full"
          label={t("maskedDomains.kind.label")}
          value={kind}
          onChange={setKind}
          options={[
            { value: "mail", label: t("maskedDomains.kind.mail") },
            { value: "masked", label: t("maskedDomains.kind.masked") },
          ]}
        />
        <p className="text-[13px] text-muted">
          {kind === "mail" ? t("maskedDomains.kind.mailHint") : t("maskedDomains.kind.maskedHint")}
        </p>
      </div>
      <div className="flex justify-end gap-2">
        <Button onClick={onCancel}>{t("common.cancel")}</Button>
        <Button type="submit" variant="primary" busy={create.isPending}>
          {t("domains.create.submit")}
        </Button>
      </div>
    </form>
  );
}

export function DomainsPage() {
  const { t } = useT();
  const pro = true;
  const domains = useDomains();
  const [creating, setCreating] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [confirmingDiscard, setConfirmingDiscard] = useState(false);

  const requestClose = () => {
    if (dirty) setConfirmingDiscard(true);
    else setCreating(false);
  };

  if (domains.isPending) return <Loading />;
  if (domains.isError) return <LoadError error={domains.error} onRetry={() => void domains.refetch()} />;

  const addButton = (
    <Button variant="primary" icon={ICONS.add} onClick={() => setCreating(true)}>
      {t("domains.add")}
    </Button>
  );

  return (
    <div className="flex flex-col gap-5">
      {domains.data.length > 0 && <div className="flex justify-end">{addButton}</div>}

      {domains.data.length === 0 ? (
        <EmptyState
          art={<NyuScene name="noAccount" />}
          title={t("domains.empty.title")}
          body={t("domains.empty.body")}
          action={addButton}
        />
      ) : (
        <ul className="rounded-card border border-hairline bg-surface">
          {domains.data.map((domain) => (
            <li key={domain.name} className="border-b border-hairline last:border-b-0">
              <Link
                to={domainUrl(domain.name)}
                className={
                  pro
                    ? "flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3 hover:bg-elevated"
                    : "flex h-full flex-col gap-3 rounded-card border border-hairline bg-surface p-4 transition-colors hover:border-accent-tint-strong hover:bg-accent-tint/30"
                }
              >
                <span className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
                  <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-accent-tint text-accent-ink">
                    <Icon icon={ICONS.website} className="size-[18px]" aria-hidden />
                  </span>
                  <span className="truncate font-semibold">{domain.name}</span>
                  {domain.kind === "masked" && <MaskedOnlyPill />}
                </span>
                <span className="flex flex-wrap items-center gap-2 text-[13px] text-muted sm:ml-auto">
                  <DnsStatusPill status={domain.dns?.status ?? null} />
                  {/* The dot ends the item before it, so a wrapped line never starts with one. */}
                  {domain.kind !== "masked" && (
                    <span>
                      {t("domains.people", { count: domain.people })}
                      {domain.aliases > 0 && "\u00a0·"}
                    </span>
                  )}
                  {domain.aliases > 0 && <span>{t("domains.aliases", { count: domain.aliases })}</span>}
                </span>
              </Link>
            </li>
          ))}
        </ul>
      )}
      <Dialog open={creating} onClose={requestClose} width="sm" labelledBy="create-domain-title">
        <CreateDomain onClose={() => setCreating(false)} onCancel={requestClose} onDirtyChange={setDirty} />
      </Dialog>
      <ConfirmDiscardDialog
        open={confirmingDiscard}
        onKeepEditing={() => setConfirmingDiscard(false)}
        onDiscard={() => {
          setConfirmingDiscard(false);
          setCreating(false);
        }}
      />
    </div>
  );
}
