import { ICONS, Icon, cx } from "@uwusuite/design";
import { nyuSvg, type NyuMood } from "@uwusuite/design/nyu-svg";
import { DEFAULT_BRAND, useBrand } from "@/state/brand";

interface LogoSymbolProps {
  className?: string;
  title?: string;
  mood?: NyuMood;
  /** Changing this number makes Nyu hop once, e.g. when new mail arrives. */
  hop?: number;
  /** Shows Nyu or not regardless of the brand in use, e.g. in a preview of unsaved settings. */
  mascot?: boolean;
}

/**
 * The server's symbol: the uploaded logo, or the app icon's envelope cat, without its tile.
 * Without logo and mascot it is a plain envelope in the accent colour.
 */
export function LogoSymbol({ className, title, mood, hop = 0, mascot: override }: LogoSymbolProps) {
  const logo = useBrand((s) => s.logo);
  const mascot = useBrand((s) => override ?? s.mascot);
  if (logo) {
    return (
      <img
        key={hop}
        src={logo}
        alt={title ?? ""}
        aria-hidden={!title}
        className={cx("object-contain", hop > 0 && "nyu-logo-hop origin-bottom", className)}
      />
    );
  }
  if (!mascot) {
    return (
      <Icon
        icon={ICONS.mail}
        key={hop}
        className={cx("text-accent", hop > 0 && "nyu-logo-hop origin-bottom", className)}
        strokeWidth={2.2}
        role={title ? "img" : undefined}
        aria-label={title}
        aria-hidden={!title}
      />
    );
  }
  // The app icon's symbol, the envelope cat, from the package's catalogue (a fixed string, no user input).
  return (
    <span
      key={hop}
      className={cx("inline-flex [&>svg]:h-full [&>svg]:w-auto", hop > 0 && "nyu-logo-hop origin-bottom", className)}
      role={title ? "img" : undefined}
      aria-label={title}
      aria-hidden={!title}
      dangerouslySetInnerHTML={{ __html: nyuSvg({ shell: "mail", mood, label: "" }) }}
    />
  );
}

/** Symbol and name: "UwUMail" with its pink "UwU", or the name an admin chose. */
export function Wordmark({ className, hop }: { className?: string; hop?: number }) {
  const name = useBrand((s) => s.name);
  return (
    <span className={cx("inline-flex min-w-0 items-center gap-2 font-extrabold tracking-[-0.02em]", className)}>
      <LogoSymbol className="h-[1.3em] w-auto max-w-[3em] shrink-0" hop={hop} />
      {name === DEFAULT_BRAND.name ? (
        <span>
          <span className="text-brand-pink-solid">UwU</span>Mail
        </span>
      ) : (
        <span className="truncate">{name}</span>
      )}
    </span>
  );
}
