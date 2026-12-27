// @vitest-environment jsdom
import "@/i18n";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ScopePicker } from "./ScopePicker";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("closes only its own list on Escape and gives the focus back", () => {
  vi.stubGlobal("fetch", () => new Promise(() => {}));
  const behind = vi.fn();
  render(
    <QueryClientProvider client={new QueryClient()}>
      <div onKeyDown={behind}>
        <ScopePicker value="all" onChange={() => {}} filter label="Applies to" />
      </div>
    </QueryClientProvider>,
  );
  const trigger = screen.getByRole("button", { name: /^Applies to: / });
  fireEvent.click(trigger);
  expect(trigger.getAttribute("aria-expanded")).toBe("true");
  const pressed = fireEvent.keyDown(screen.getByRole("textbox"), { key: "Escape" });
  expect(pressed).toBe(false);
  expect(behind).not.toHaveBeenCalled();
  expect(trigger.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(trigger);
});
