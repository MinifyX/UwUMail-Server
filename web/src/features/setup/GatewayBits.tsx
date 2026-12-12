import { Button, Field, TextInput, ICONS, Icon as SuiteIcon, cx, Dialog } from "@uwusuite/design";
import { CirclePlus, Link2 } from "lucide-react";
import { useState, type FormEvent } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { useT } from "@/i18n";
import type { CloudflareResult, GatewayHostChange, GatewayView, Reachability } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { Link } from "@/lib/router";
import { toast } from "@/state/toasts";
import { Cancelled, usePasswordConfirmation } from "@/features/security/ConfirmPassword";
import { CheckLines, SubHeading } from "./SetupBits";
import { gatewayLines, reachabilityLines, recommendation } from "./reach";
import { useForgetGateway, useGateway, useGatewayCloudflare, usePairGateway } from "./queries";

export const GATEWAY_DOCS = "https://github.com/MinifyX/UwUMail-Server/blob/main/docs/gateway.md";

const RECOMMENDATION_TONE = {
  gateway: "bg-warning-tint text-warning-ink",
  direct: "bg-success-tint text-success-ink",
  paired: "bg-success-tint text-success-ink",
  unknown: "bg-canvas text-muted",
} as const;

/** Updates and restarts of the gateway's VPS live in the update centre; here is only the way there. */
function GatewayMachineActions({ view }: { view: GatewayView }) {
  const { t } = useT();
  if (!view.canInstall || !view.machine) return null;
  return (
    <div className="flex flex-col gap-2 border-t border-hairline pt-4">
      <SubHeading icon={ICONS.server}>{t("setup.gateway.machine.title")}</SubHeading>
      <Link to="/admin/updates" className="self-start text-[13px] text-accent-ink hover:underline">
        {t("setup.gateway.machine.toUpdates")}
      </Link>
    </div>
  );
}

const CHANGE_ICONS = {
  none: { icon: ICONS.success, className: "text-success-ink" },
  create: { icon: CirclePlus, className: "text-accent-ink" },
  update: { icon: CirclePlus, className: "text-accent-ink" },
  replace: { icon: ICONS.warning, className: "text-warning-ink" },
  skip: { icon: ICONS.help, className: "text-muted" },
} as const;

/**
 * Points the server's host names at the gateway's addresses at Cloudflare: first what would change,
 * then, on a second click, the change. Addresses that point elsewhere only go with a tick.
 */
function GatewayCloudflare({ hostname, explain }: { hostname: string; explain: boolean }) {
  const { t } = useT();
  const errorText = useErrorText();
  const cloudflare = useGatewayCloudflare();
  const [open, setOpen] = useState(false);
  const [token, setToken] = useState("");
  const [plan, setPlan] = useState<GatewayHostChange[] | null>(null);
  const [replace, setReplace] = useState(false);
  const [results, setResults] = useState<CloudflareResult[] | null>(null);

  if (!open) {
    return (
      <Button size="sm" icon={ICONS.cloud} className="self-start" onClick={() => setOpen(true)}>
        {t("setup.gateway.cloudflare.open")}
      </Button>
    );
  }

  const close = () => {
    setOpen(false);
    setToken("");
    setPlan(null);
    setResults(null);
  };
  const check = (event: FormEvent) => {
    event.preventDefault();
    setResults(null);
    cloudflare.mutate(
      { token, apply: false, replace: false },
      {
        onSuccess: (answer) => {
          setPlan(answer.plan);
          setReplace(false);
        },
        onError: (error) => toast(errorText(error), "error"),
      },
    );
  };
  const apply = () => {
    cloudflare.mutate(
      { token, apply: true, replace },
      {
        onSuccess: (answer) => {
          setPlan(null);
          setResults(answer.results ?? []);
          // The token was only needed for these requests.
          setToken("");
          toast(t("setup.gateway.cloudflare.done"), "success");
        },
        onError: (error) => toast(errorText(error), "error"),
      },
    );
  };

  const elsewhere = plan?.some((change) => change.action === "replace") ?? false;
  const changes =
    plan?.filter((change) => change.action === "create" || change.action === "update" || change.action === "replace") ??
    [];
  const applicable = changes.some((change) => change.action !== "replace" || replace);

  return (
    <form className="flex flex-col gap-3 rounded-card border border-hairline bg-canvas p-4" onSubmit={check}>
      <SubHeading icon={ICONS.cloud}>{t("setup.gateway.cloudflare.title")}</SubHeading>
      <p className="text-[13px] text-muted">{t("setup.gateway.cloudflare.body", { hostname })}</p>
      <Field label={t("setup.cloudflare.token")} hint={explain ? t("setup.cloudflare.tokenHint") : undefined}>
        {(id) => (
          <TextInput
            id={id}
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={token}
            onChange={(event) => {
              setToken(event.target.value);
              setPlan(null);
            }}
          />
        )}
      </Field>
      {plan && (
        <ul className="flex flex-col gap-1.5">
          {changes.length === 0 && <li className="text-[13px] text-muted">{t("setup.gateway.cloudflare.nothing")}</li>}
          {plan.map((change) => {
            const { icon: Icon, className } = CHANGE_ICONS[change.action];
            const current = change.current.length > 0 ? change.current.join(", ") : t("setup.gateway.cloudflare.none");
            return (
              <li key={`${change.recordType}-${change.name}`} className="flex gap-2 text-[13px]">
                <Icon className={cx("mt-0.5 size-4 shrink-0", className)} aria-hidden />
                <span className="min-w-0 break-words">
                  {change.action !== "skip" && <span className="font-semibold">{change.recordType} </span>}
                  {change.name}: {t(`setup.gateway.cloudflare.actions.${change.action}`)}
                  {change.note && (
                    <span className="text-muted"> ({t(`setup.gateway.cloudflare.notes.${change.note}`)})</span>
                  )}
                  {change.action !== "skip" && change.action !== "none" && (
                    <span className="block font-mono text-[12px] text-muted">
                      {t("setup.gateway.cloudflare.current")}: {current}
                      {change.proxied && ` (${t("setup.gateway.cloudflare.proxied")})`} →{" "}
                      {change.wanted.length > 0 ? change.wanted.join(", ") : t("setup.gateway.cloudflare.none")}
                    </span>
                  )}
                </span>
              </li>
            );
          })}
        </ul>
      )}
      {elsewhere && (
        <fieldset className="flex flex-col gap-1.5">
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              className="size-4 accent-pink"
              checked={replace}
              onChange={(event) => setReplace(event.target.checked)}
            />
            <span className="font-semibold">{t("setup.gateway.cloudflare.replace")}</span>
          </label>
          <p className="rounded-control bg-warning-tint px-3 py-2 text-[12px] text-warning-ink">
            {t("setup.gateway.cloudflare.replaceHint")}
          </p>
        </fieldset>
      )}
      <div className="flex flex-wrap gap-2">
        {plan && changes.length > 0 ? (
          <Button
            variant="primary"
            icon={ICONS.cloud}
            busy={cloudflare.isPending}
            disabled={!token.trim() || !applicable}
            onClick={apply}
          >
            {t("setup.gateway.cloudflare.apply")}
          </Button>
        ) : (
          <Button
            type="submit"
            variant="primary"
            icon={ICONS.cloud}
            busy={cloudflare.isPending}
            disabled={!token.trim()}
          >
            {t("setup.gateway.cloudflare.check")}
          </Button>
        )}
        <Button variant="ghost" onClick={close}>
          {t("common.cancel")}
        </Button>
      </div>
      {results && (
        <ul className="flex flex-col gap-1.5">
          {results.length === 0 && <li className="text-[13px] text-muted">{t("setup.gateway.cloudflare.nothing")}</li>}
          {results.map((result) => (
            <li key={`${result.recordType}-${result.name}`} className="text-[13px]">
              <span className="font-semibold">{result.recordType}</span> {result.name}:{" "}
              {t(`setup.cloudflare.outcome.${result.outcome}`)}
              {result.error && <span className="text-muted"> ({result.error})</span>}
            </li>
          ))}
        </ul>
      )}
    </form>
  );
}

/** Where the server stands on the internet, and what Nyu makes of it. */
export function ReachabilityChecks({ reach, explain }: { reach: Reachability; explain: boolean }) {
  const { t } = useT();
  const advice = recommendation(reach);
  const sources = reach.addresses.flatMap((address) => (address.provider ? [address.provider] : []));
  return (
    <div className="flex flex-col gap-4">
      <p className={cx("rounded-control px-3 py-2.5 text-[13px] font-semibold", RECOMMENDATION_TONE[advice])}>
        {t(`setup.reach.recommend.${advice}`)}
      </p>
      <div className="flex flex-col gap-3">
        <SubHeading icon={ICONS.website}>{t("setup.reach.addressTitle")}</SubHeading>
        <CheckLines lines={reachabilityLines(reach)} explain={explain} />
      </div>
      {sources.length > 0 && (
        <p className="text-[12px] text-muted">
          {t("setup.reach.source")}{" "}
          {[...new Map(sources.map((source) => [source.key, source])).values()].map((source, index) => (
            <span key={source.key}>
              {index > 0 && ", "}
              <a href={source.source} target="_blank" rel="noreferrer" className="underline hover:text-ink">
                {t(`setup.reach.providers.${source.key}`)}
              </a>
            </span>
          ))}
        </p>
      )}
    </div>
  );
}

/** The gateway: its state, pairing with a code, and forgetting it. */
export function GatewayPanel({ hostname, explain }: { hostname: string; explain: boolean }) {
  const { t } = useT();
  const errorText = useErrorText();
  const gateway = useGateway();
  const pair = usePairGateway();
  const forget = useForgetGateway();
  const { confirmed, dialog } = usePasswordConfirmation();
  const [code, setCode] = useState("");
  const [error, setError] = useState<unknown>(null);
  const [another, setAnother] = useState(false);
  const [forgetOpen, setForgetOpen] = useState(false);

  if (gateway.isPending) return <Loading />;
  if (gateway.isError) return <LoadError error={gateway.error} onRetry={() => void gateway.refetch()} />;
  const view = gateway.data;
  const showForm = view.state === "none" || view.state === "refused" || another;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    try {
      await confirmed((password) => pair.mutateAsync({ code: code.trim(), password }));
      setCode("");
      setAnother(false);
      toast(t("setup.gateway.paired"), "success");
    } catch (failure) {
      if (!(failure instanceof Cancelled)) setError(failure);
    }
  };

  const confirmForget = async () => {
    setForgetOpen(false);
    try {
      await confirmed((password) => forget.mutateAsync(password));
      toast(t("setup.gateway.forgotten"), "success");
    } catch (failure) {
      if (!(failure instanceof Cancelled)) toast(errorText(failure), "error");
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <CheckLines lines={gatewayLines(view, hostname)} explain={explain} />
      {view.fromConfig && view.state !== "none" && (
        <p className="rounded-control bg-canvas px-3 py-2 text-[13px] text-muted">{t("setup.gateway.fromConfig")}</p>
      )}
      {/* Not behind `explain`: whoever pairs a gateway has to read this, in Pro mode as well. */}
      {showForm && (
        <p className="rounded-control bg-canvas px-3 py-2 text-[13px] text-muted">{t("setup.gateway.vpsAlone")}</p>
      )}
      {showForm ? (
        <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
          {explain && <p className="text-[13px] text-muted">{t("setup.gateway.howTo")}</p>}
          <Field
            label={t("setup.gateway.codeLabel")}
            hint={t("setup.gateway.codeHint")}
            error={error ? errorText(error) : undefined}
          >
            {(id) => (
              <textarea
                id={id}
                rows={3}
                required
                spellCheck={false}
                autoComplete="off"
                placeholder="uwugw1…"
                className="w-full rounded-control border border-line bg-surface px-3.5 py-2.5 font-mono text-[13px] break-all focus:border-accent focus:shadow-focus focus:outline-none"
                value={code}
                onChange={(event) => setCode(event.target.value)}
              />
            )}
          </Field>
          <div className="flex flex-wrap items-center justify-between gap-3">
            <a
              href={GATEWAY_DOCS}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 text-[13px] font-semibold text-accent-ink hover:underline"
            >
              <SuiteIcon icon={ICONS.guide} className="size-4" aria-hidden />
              {t("setup.reach.docs")}
            </a>
            <div className="flex gap-2">
              {another && <Button onClick={() => setAnother(false)}>{t("common.cancel")}</Button>}
              <Button type="submit" variant="primary" icon={Link2} busy={pair.isPending} disabled={!code.trim()}>
                {t("setup.gateway.pair")}
              </Button>
            </div>
          </div>
        </form>
      ) : (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" icon={Link2} onClick={() => setAnother(true)}>
            {t("setup.gateway.pairOther")}
          </Button>
          <Button
            size="sm"
            variant="danger"
            icon={ICONS.disconnect}
            busy={forget.isPending}
            onClick={() => setForgetOpen(true)}
          >
            {t("setup.gateway.forget")}
          </Button>
        </div>
      )}
      {!showForm && view.addresses.length > 0 && <GatewayCloudflare hostname={hostname} explain={explain} />}
      {!showForm && <GatewayMachineActions view={view} />}
      <Dialog open={forgetOpen} onClose={() => setForgetOpen(false)} title={t("setup.gateway.forgetTitle")} width="sm">
        <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
          <p className="text-sm text-muted">{t("setup.gateway.forgetBody")}</p>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setForgetOpen(false)}>{t("common.cancel")}</Button>
            <Button variant="danger" icon={ICONS.disconnect} onClick={() => void confirmForget()}>
              {t("setup.gateway.forgetConfirm")}
            </Button>
          </div>
        </div>
      </Dialog>
      {dialog}
    </div>
  );
}
