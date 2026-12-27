import { useEffect, useState } from "react";
import { useT } from "@/i18n";
import { toast } from "@/state/toasts";

/** Copies text; `false` where the browser refuses or has no clipboard (a page without HTTPS). */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** Copies text for a button: `copied` holds for a moment, a failure is said in a toast. */
export function useCopy() {
  const { t } = useT();
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);
  const copy = async (text: string) => {
    const done = await copyText(text);
    setCopied(done);
    if (!done) toast(t("common.copyFailed"), "error");
    return done;
  };
  return { copied, copy };
}
