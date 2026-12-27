// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, expect, it } from "vitest";
import { ListTextarea } from "./ListTextarea";

afterEach(cleanup);

it("keeps what is typed and follows a list changed elsewhere", () => {
  function Host() {
    const [list, setList] = useState(["192.0.2.1"]);
    return (
      <>
        <ListTextarea aria-label="list" value={list} onChange={setList} />
        <output>{list.join("|")}</output>
        <button type="button" onClick={() => setList(["198.51.100.1"])}>
          reset
        </button>
      </>
    );
  }
  render(<Host />);
  const box = screen.getByRole<HTMLTextAreaElement>("textbox");
  fireEvent.change(box, { target: { value: "192.0.2.1\n" } });
  expect(box.value).toBe("192.0.2.1\n");
  fireEvent.change(box, { target: { value: "192.0.2.1\n192.0.2.2" } });
  expect(screen.getByRole("status").textContent).toBe("192.0.2.1|192.0.2.2");
  fireEvent.click(screen.getByText("reset"));
  expect(box.value).toBe("198.51.100.1");
});

it("shows an entry that is read differently than it is kept", () => {
  const parse = (text: string) => text.toLowerCase().split(/\s+/).filter(Boolean);
  render(<ListTextarea aria-label="list" value={["Example.com", "a b"]} onChange={() => {}} parse={parse} />);
  expect(screen.getByRole<HTMLTextAreaElement>("textbox").value).toBe("Example.com\na b");
});
