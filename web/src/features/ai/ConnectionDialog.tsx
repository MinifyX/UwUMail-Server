import { Button, Dialog, Field, Select, TextInput, Toggle } from "@uwusuite/design";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useState, type FormEvent } from "react";
import { ConfirmCloseSecretDialog } from "@/components/ui/ConfirmCloseSecretDialog";
import { ConfirmDiscardDialog } from "@/components/ui/ConfirmDiscardDialog";
import { DialogFooter, useDialogFooter } from "@/components/ui/DialogFooter";
import { Cancelled } from "@/features/security/ConfirmPassword";
import { CopyTextButton } from "@/features/security/SecurityBits";
import { useT } from "@/i18n";
import { api } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { toast } from "@/state/toasts";
import {
  ACCOUNT_AI,
  SHARED_ACCESS,
  connectionsKey,
  defaultScopes,
  readImplied,
  scopeGroups,
  toggleScope,
  type AiConnection,
  type AiConnectionInput,
  type AiTokenCreated,
  type AiView,
  type SharedAccess,
} from "./model";

type Confirmed = <T>(action: (password?: string) => Promise<T>) => Promise<T>;

function startOf(view: AiView, connection: AiConnection | null): AiConnectionInput {
  if (connection) {
    return {
      name: connection.name,
      scopes: connection.scopes,
      folders: { hidden: connection.folders.hidden },
      shared: connection.shared,
    };
  }
  return {
    name: "",
    scopes: defaultScopes(view.scopes),
    folders: { hidden: view.folders.filter((folder) => folder.hiddenAtFirst).map((folder) => folder.id) },
    shared: {},
  };
}

/** The choices of a connection: name, scopes, folders and shared mailboxes, as on the consent page. */
function ConnectionForm({
  view,
  connection,
  confirmed,
  onDone,
  onCreated,
  onDirtyChange,
  footerSlot,
}: {
  view: AiView;
  connection: AiConnection | null;
  confirmed: Confirmed;
  onDone: () => void;
  onCreated: (created: AiTokenCreated) => void;
  onDirtyChange: (dirty: boolean) => void;
  footerSlot: HTMLElement | null;
}) {
  const { t } = useT();
  const formId = useId();
  const errorText = useErrorText();
  const queryClient = useQueryClient();
  const [start] = useState(() => startOf(view, connection));
  const [draft, setDraft] = useState(start);
  const dirty = JSON.stringify(draft) !== JSON.stringify(start);
  useEffect(() => {
    onDirtyChange(dirty);
    return () => onDirtyChange(false);
  }, [dirty, onDirtyChange]);

  const save = useMutation({
    mutationFn: (): Promise<AiConnection | AiTokenCreated> =>
      confirmed<AiConnection | AiTokenCreated>((password) =>
        connection
          ? api<AiConnection>(`${ACCOUNT_AI}/connections/${connection.id}`, {
              method: "PATCH",
              body: { ...draft, password },
            })
          : api<AiTokenCreated>(`${ACCOUNT_AI}/connections`, { method: "POST", body: { ...draft, password } }),
      ),
    onSuccess: (result) => {
      void queryClient.invalidateQueries({ queryKey: connectionsKey });
      if ("secret" in result) {
        onCreated(result);
      } else {
        toast(t("ai.connections.saved"), "success");
        onDone();
      }
    },
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    save.mutate();
  };
  const failed = save.isError && !(save.error instanceof Cancelled);
  const hidden = new Set(draft.folders.hidden);
  const setFolder = (id: number, visible: boolean) =>
    setDraft({
      ...draft,
      folders: {
        hidden: visible ? draft.folders.hidden.filter((other) => other !== id) : [...draft.folders.hidden, id],
      },
    });
  const setShared = (owner: number, access: SharedAccess) =>
    setDraft({ ...draft, shared: { ...draft.shared, [String(owner)]: access } });

  return (
    <form id={formId} className="flex flex-col gap-5 px-6 pt-1 pb-6" onSubmit={submit}>
      <Field label={t("ai.form.name")} hint={t("ai.form.nameHint")}>
        {(id) => (
          <TextInput
            id={id}
            autoFocus
            required
            maxLength={60}
            value={draft.name}
            onChange={(event) => setDraft({ ...draft, name: event.target.value })}
          />
        )}
      </Field>

      <fieldset className="flex flex-col gap-3">
        <legend className="mb-1 text-[13px] font-semibold text-muted">{t("ai.form.scopes")}</legend>
        {view.scopes.length === 0 && <p className="text-[13px] text-muted">{t("ai.form.noScopes")}</p>}
        {scopeGroups(view.scopes).map((group) => (
          <div key={group.area} className="flex flex-col gap-3 border-b border-hairline pb-3 last:border-b-0">
            <p className="text-sm font-semibold">{t(`ai.areas.${group.area}`)}</p>
            {group.scopes.map((scope) => {
              const implied = readImplied(draft.scopes, scope);
              return (
                <Toggle
                  key={scope}
                  checked={draft.scopes.includes(scope)}
                  disabled={implied}
                  onChange={(on) => setDraft({ ...draft, scopes: toggleScope(draft.scopes, scope, on) })}
                  label={t(`ai.scopes.${scope.replace(/^mcp:/, "").replace(".", "_")}`)}
                  description={
                    implied
                      ? t("ai.form.readImplied")
                      : t(`ai.scopeHints.${scope.replace(/^mcp:/, "").replace(".", "_")}`)
                  }
                />
              );
            })}
          </div>
        ))}
        <p className="text-[12px] text-muted">{t("ai.form.askFirst")}</p>
      </fieldset>

      {view.folders.length > 0 && (
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-1 text-[13px] font-semibold text-muted">{t("ai.form.folders")}</legend>
          <p className="text-[12px] text-muted">{t("ai.form.foldersHint")}</p>
          <div className="grid gap-2 sm:grid-cols-2">
            {view.folders.map((folder) => (
              <label key={folder.id} className="flex items-center gap-2 text-sm">
                <input
                  type="checkbox"
                  className="size-4 accent-pink"
                  checked={!hidden.has(folder.id)}
                  onChange={(event) => setFolder(folder.id, event.target.checked)}
                />
                <span className="truncate">{folder.name}</span>
              </label>
            ))}
          </div>
        </fieldset>
      )}

      {view.shared.length > 0 && (
        <fieldset className="flex flex-col gap-3">
          <legend className="mb-1 text-[13px] font-semibold text-muted">{t("ai.form.shared")}</legend>
          {view.shared.map((owner) => (
            <Field key={owner.ownerId} label={owner.name ? `${owner.name} (${owner.login})` : owner.login}>
              {(id) => (
                <Select
                  id={id}
                  value={draft.shared[String(owner.ownerId)] ?? "same"}
                  onChange={(event) => setShared(owner.ownerId, event.target.value as SharedAccess)}
                >
                  {SHARED_ACCESS.map((access) => (
                    <option key={access} value={access}>
                      {t(`ai.shared.${access}`)}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
          ))}
        </fieldset>
      )}

      {failed && (
        <p role="alert" className="text-[13px] text-danger-ink">
          {errorText(save.error)}
        </p>
      )}
      <DialogFooter slot={footerSlot}>
        <Button onClick={onDone}>{t("common.cancel")}</Button>
        <Button
          type="submit"
          form={formId}
          variant="primary"
          busy={save.isPending}
          disabled={draft.scopes.length === 0 || !draft.name.trim() || (connection !== null && !dirty)}
        >
          {connection ? t("common.save") : t("ai.connections.create")}
        </Button>
      </DialogFooter>
    </form>
  );
}

/** The token of a new connection, readable only at this moment. */
function CreatedView({ created, onClose }: { created: AiTokenCreated; onClose: () => void }) {
  const { t } = useT();
  return (
    <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
      <p className="text-sm text-muted">{t("ai.connections.createdBody", { name: created.connection.name })}</p>
      <div className="flex flex-col gap-2 rounded-control bg-canvas px-4 py-3">
        <span className="text-[12px] font-semibold text-muted">{t("ai.connections.token")}</span>
        <code className="font-mono text-sm break-all select-all">{created.secret}</code>
      </div>
      <p className="text-[12px] text-muted">{t("ai.connections.createdHint")}</p>
      <div className="flex flex-wrap justify-between gap-2">
        <CopyTextButton value={created.secret} label={t("ai.connections.copy")} />
        <Button variant="primary" onClick={onClose}>
          {t("common.done")}
        </Button>
      </div>
    </div>
  );
}

/** New token or Edit: one dialog, which shows the new token once at the end. */
export function ConnectionDialog({
  view,
  open,
  connection,
  confirmed,
  onClose,
}: {
  view: AiView;
  open: boolean;
  /** The connection to edit; null makes a new token. */
  connection: AiConnection | null;
  confirmed: Confirmed;
  onClose: () => void;
}) {
  const { t } = useT();
  const [created, setCreated] = useState<AiTokenCreated | null>(null);
  const [dirty, setDirty] = useState(false);
  const [confirmingDiscard, setConfirmingDiscard] = useState(false);
  const [confirmingSecret, setConfirmingSecret] = useState(false);
  const { footer, slot } = useDialogFooter();

  const close = () => {
    setCreated(null);
    onClose();
  };
  const requestClose = () => {
    if (created) setConfirmingSecret(true);
    else if (dirty) setConfirmingDiscard(true);
    else close();
  };
  const title = created
    ? t("ai.connections.createdTitle")
    : connection
      ? t("ai.connections.editTitle", { name: connection.name })
      : t("ai.connections.newTitle");

  return (
    <>
      <Dialog
        open={open || created !== null}
        onClose={requestClose}
        title={title}
        footer={created ? undefined : footer}
      >
        {created ? (
          <CreatedView created={created} onClose={close} />
        ) : (
          open && (
            <ConnectionForm
              view={view}
              connection={connection}
              confirmed={confirmed}
              onDone={close}
              onCreated={setCreated}
              onDirtyChange={setDirty}
              footerSlot={slot}
            />
          )
        )}
      </Dialog>
      <ConfirmDiscardDialog
        open={confirmingDiscard}
        onKeepEditing={() => setConfirmingDiscard(false)}
        onDiscard={() => {
          setConfirmingDiscard(false);
          close();
        }}
      />
      <ConfirmCloseSecretDialog
        open={confirmingSecret}
        onBack={() => setConfirmingSecret(false)}
        onClose={() => {
          setConfirmingSecret(false);
          close();
        }}
      />
    </>
  );
}
