import { Button, Card, Field, TextInput, Toggle } from "@uwusuite/design";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { useT } from "@/i18n";
import { api } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { toast } from "@/state/toasts";
import { ADMIN_MCP, LIMITS, adminMcpKey, type McpPolicy } from "./model";

/** Server → Settings → AI → AI assistants (MCP): the switch for the server and the limits. */
export function AdminMcpCard() {
  const { t } = useT();
  const errorText = useErrorText();
  const queryClient = useQueryClient();
  const query = useQuery({ queryKey: adminMcpKey, queryFn: () => api<McpPolicy>(ADMIN_MCP) });
  const [draft, setDraft] = useState<McpPolicy | null>(null);
  const save = useMutation({
    mutationFn: (policy: McpPolicy) => api<McpPolicy>(ADMIN_MCP, { method: "PUT", body: policy }),
    onSuccess: (next) => {
      queryClient.setQueryData(adminMcpKey, next);
      void queryClient.invalidateQueries({ queryKey: ["account", "ai"] });
      setDraft(null);
      toast(t("common.saved"), "success");
    },
    onError: (failure) => toast(errorText(failure), "error"),
  });

  if (query.isPending) return <Loading />;
  if (query.isError) return <LoadError error={query.error} onRetry={() => void query.refetch()} />;
  const shown = draft ?? query.data;
  const outOfRange = LIMITS.some(({ key, scale, min, max }) => {
    const value = shown[key] / scale;
    return !Number.isFinite(value) || value < min || value > max;
  });

  return (
    <Card title={t("ai.admin.title")}>
      <p className="-mt-1 mb-4 text-[13px] text-muted">{t("ai.admin.intro")}</p>
      <div className="flex flex-col gap-4">
        <Toggle
          checked={shown.enabled}
          onChange={(enabled) => setDraft({ ...shown, enabled })}
          label={t("ai.admin.enabled")}
          description={t("ai.admin.enabledHint")}
        />
        <div className="grid gap-3 border-t border-hairline pt-4 sm:grid-cols-2">
          {LIMITS.map(({ key, scale, min, max }) => (
            <Field key={key} label={t(`ai.admin.limits.${key}`)} hint={t("ai.admin.range", { min, max })}>
              {(id) => (
                <TextInput
                  id={id}
                  type="number"
                  inputMode="numeric"
                  min={min}
                  max={max}
                  value={Math.round(shown[key] / scale)}
                  onChange={(event) => setDraft({ ...shown, [key]: Number(event.target.value) * scale })}
                />
              )}
            </Field>
          ))}
        </div>
      </div>
      <div className="mt-4 flex items-center justify-end gap-2 border-t border-hairline pt-4">
        {draft && (
          <Button variant="ghost" onClick={() => setDraft(null)}>
            {t("ai.admin.reset")}
          </Button>
        )}
        <Button
          variant="primary"
          disabled={!draft || outOfRange}
          busy={save.isPending}
          onClick={() => draft && save.mutate(draft)}
        >
          {t("common.save")}
        </Button>
      </div>
    </Card>
  );
}
