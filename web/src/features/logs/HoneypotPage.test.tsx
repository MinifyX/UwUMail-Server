import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

const api = vi.fn();
vi.mock("@/lib/api", () => ({ api: (...args: unknown[]) => api(...args) }));
vi.mock("@/lib/errors", () => ({ useErrorText: () => (error: unknown) => String(error) }));
vi.mock("@/i18n", () => ({
  useT: () => ({
    t: (key: string, values?: { kind?: string }) => (values?.kind ? `${key}(${values.kind})` : key),
    i18n: { language: "en" },
  }),
}));

const { HoneypotPage } = await import("./HoneypotPage");

afterEach(cleanup);

const event = { at: 1, login: "admin@example.com", protocol: "imap", client: "", kind: "login", mail: false };

it("shows origin and kind of password as text, and older lines without them", async () => {
  api.mockResolvedValue({
    decoys: [],
    baits: [],
    suggestions: [],
    events: [
      { ...event, id: 3, ip: "203.0.113.7", detail: "common", client: "name: <b>Probe</b>" },
      { ...event, id: 2, ip: "198.51.100.4", detail: "" },
      { ...event, id: 1, ip: "192.0.2.1", kind: "command", detail: "other" },
    ],
    blocks: [{ network: "203.0.113.0", ip: "203.0.113.7", login: "admin@example.com", since: 1, until: 2 }],
    origins: {
      "203.0.113.7": { country: "NL", asn: 64496, operator: "Example Hosting" },
      "192.0.2.1": { country: "", asn: 64497, operator: "" },
    },
    trapCatches: [],
    trapBlocks: [],
    languages: ["de", "en"],
  });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <HoneypotPage />
    </QueryClientProvider>,
  );
  const rows = (await screen.findAllByRole("row")).map((row) => row.textContent);
  expect(rows[1]).toContain("logs.honeypot.events.origin: Netherlands · AS64496 Example Hosting");
  expect(rows[1]).toContain("events.password(logs.honeypot.events.passwordKinds.common)");
  expect(rows[1]).toContain("name: <b>Probe</b>");
  expect(rows[2]).not.toContain("events.origin");
  expect(rows[2]).not.toContain("events.password");
  expect(rows[3]).toContain("origin: AS64497");
  expect(rows[3]).not.toContain("events.password");
  expect(screen.getAllByText(/Netherlands/)).toHaveLength(2);
});
