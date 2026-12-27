// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { PageTitle } from "./PageTitle";

afterEach(cleanup);

it("names the page in the browser tab while it is shown", () => {
  const { rerender, unmount } = render(<PageTitle>People</PageTitle>);
  expect(document.title).toBe("People – UwUMail");
  rerender(<PageTitle>Domains</PageTitle>);
  expect(document.title).toBe("Domains – UwUMail");
  unmount();
  expect(document.title).toBe("UwUMail");
});
