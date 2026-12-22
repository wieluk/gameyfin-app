import { fireEvent, render } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { CoverArt } from "./CoverArt";

describe("CoverArt", () => {
  it("draws the same landscape for the same title, with the title on a poster only", () => {
    const poster = render(<CoverArt title="Celeste" sizes="160px" />).container;
    const again = render(<CoverArt title="Celeste" sizes="160px" />).container;
    const thumb = render(<CoverArt title="Celeste" />).container;
    expect(poster.innerHTML).toBe(again.innerHTML);
    expect(poster.textContent).toBe("Celeste");
    expect(thumb.textContent).toBe("");
  });

  it("replaces a cover that fails to load, and tries a new address again", () => {
    const { container, rerender } = render(<CoverArt title="Celeste" url="/old.png" />);
    fireEvent.error(container.querySelector("img")!);
    expect(container.querySelector("[data-landscape]")).not.toBeNull();
    rerender(<CoverArt title="Celeste" url="/new.png" />);
    expect(container.querySelector("img")?.getAttribute("src")).toBe("/new.png");
  });
});
