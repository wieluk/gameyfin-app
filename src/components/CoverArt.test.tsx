import { fireEvent, render } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { CoverArt } from "./CoverArt";

describe("CoverArt", () => {
  it("draws the same landscape for the same title, with the title on a poster only", () => {
    const poster = render(<CoverArt title="Celeste" shape="poster" />).container;
    const again = render(<CoverArt title="Celeste" shape="poster" />).container;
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

  it("loads a scaled copy, and only in view, when told how wide it is drawn", () => {
    const { container, rerender } = render(<CoverArt title="Celeste" url="/a.png?profile=0" sizes="40px" />);
    const img = container.querySelector("img")!;
    expect(img.getAttribute("srcset")).toContain("/a.png?profile=0&w=160 160w");
    expect(img.getAttribute("loading")).toBe("lazy");
    rerender(<CoverArt title="Celeste" url="/a.png" />);
    expect(container.querySelector("img")!.hasAttribute("srcset")).toBe(false);
  });
});
