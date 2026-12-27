import { useState, type TextareaHTMLAttributes } from "react";

/** The entries of a list written one per line; spaces separate them too. */
export const parseLines = (text: string) => text.split(/\s+/).filter(Boolean);

type Props = Omit<TextareaHTMLAttributes<HTMLTextAreaElement>, "value" | "onChange"> & {
  value: string[] | null | undefined;
  onChange: (list: string[]) => void;
  parse?: (text: string) => string[];
};

/**
 * A list edited as text. The text stays as typed (an open line, a comma at the end) for as long as
 * it means the same list as `value`; a list changed elsewhere, e.g. by discarding, replaces it.
 */
export function ListTextarea({ value, onChange, parse = parseLines, ...rest }: Props) {
  const list = value ?? [];
  const [text, setText] = useState(() => list.join("\n"));
  const outside = list.join("\n");
  // Both sides parsed: an entry that reads differently itself (a space, a capital) must not loop here.
  if (parse(text).join("\n") !== parse(outside).join("\n")) setText(outside);
  return (
    <textarea
      rows={2}
      autoComplete="off"
      autoCapitalize="none"
      autoCorrect="off"
      spellCheck={false}
      className="w-full rounded-control border border-line bg-surface px-3.5 py-2.5 font-mono text-[13px] focus:border-accent focus:shadow-focus focus:outline-none disabled:opacity-60"
      {...rest}
      value={text}
      onChange={(event) => {
        setText(event.target.value);
        onChange(parse(event.target.value));
      }}
    />
  );
}
