import { useLayoutEffect, useRef, type ComponentProps } from "react";
import { setPageTitle } from "@/lib/brand";

/** The page's `<h1>`, whose words also name the page in the browser tab. */
export function PageTitle({ ref, ...props }: ComponentProps<"h1">) {
  const own = useRef<HTMLHeadingElement>(null);
  // After every render: the words can change with the data and the language.
  useLayoutEffect(() => setPageTitle(own.current?.textContent.trim() ?? ""));
  useLayoutEffect(() => () => setPageTitle(""), []);
  return (
    <h1
      ref={(element) => {
        own.current = element;
        if (typeof ref === "function") ref(element);
        else if (ref) ref.current = element;
      }}
      {...props}
    />
  );
}
