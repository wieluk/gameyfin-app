import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { WaitingQueue } from "./WaitingQueue";
import { testEntry, testGame } from "@/lib/testing";

const ROW = 50;
const onChange = vi.fn(() => Promise.resolve());

function grips() {
  const { container } = render(
    <WaitingQueue
      entries={["A", "B", "C"].map((title, i) =>
        testEntry({ kind: "queued", position: i + 1 }, { game: testGame({ id: i + 1, title }) }))}
      onChange={onChange}
    />,
  );
  // jsdom has no layout, so the rows get one: 50 px each, stacked from the top.
  const box = (top: number, height: number) =>
    () => ({ left: 0, right: 400, top, bottom: top + height, height, width: 400 }) as DOMRect;
  const list = screen.getByRole("group", { name: "Waiting downloads" });
  list.getBoundingClientRect = box(0, 3 * ROW);
  Array.from(list.children).forEach((row, i) => {
    row.getBoundingClientRect = box(i * ROW, ROW);
    Object.defineProperties(row, { offsetTop: { value: i * ROW }, offsetHeight: { value: ROW } });
  });
  return Array.from(container.querySelectorAll<HTMLElement>("[data-queue-grip]"));
}

const at = (y: number, x = 20) => ({ pointerId: 1, isPrimary: true, button: 0, clientX: x, clientY: y });

function drag(grip: HTMLElement, y: number, x?: number) {
  fireEvent.pointerDown(grip, at(10));
  fireEvent.pointerMove(grip, at(y, x));
  fireEvent.pointerUp(grip, at(y, x));
}

describe("WaitingQueue", () => {
  beforeEach(() => {
    onChange.mockClear();
    HTMLElement.prototype.setPointerCapture = vi.fn();
  });

  it("drops a game below the one it was dragged past", () => {
    drag(grips()[0], 2 * ROW + 40);
    expect(onChange).toHaveBeenCalledExactlyOnceWith("after", 1, 3);
  });

  it("drops a game above the one it was dragged onto", () => {
    drag(grips()[2], 10);
    expect(onChange).toHaveBeenCalledExactlyOnceWith("before", 3, 1);
  });

  it("changes nothing when dropped where it was or outside the list", () => {
    const [first] = grips();
    drag(first, 30);
    drag(first, 2 * ROW, 900);
    expect(onChange).not.toHaveBeenCalled();
  });

  it("carries the row along and shows where the others will end up", () => {
    const [first] = grips();
    const rows = Array.from(screen.getByRole("group", { name: "Waiting downloads" }).children) as HTMLElement[];
    fireEvent.pointerDown(first, at(10));
    fireEvent.pointerMove(first, at(ROW + 40));
    expect(rows[0].style.transform).toBe("translateY(80px)");
    expect(rows.map((row) => row.textContent!.slice(0, 3))).toEqual(["#2A", "#1B", "#3C"]);
    fireEvent.pointerCancel(first, at(ROW + 40));
    expect(rows.every((row) => !row.style.transform)).toBe(true);
  });

  it("puts a game last when dragged past the end", () => {
    drag(grips()[0], 900);
    expect(onChange).toHaveBeenCalledExactlyOnceWith("after", 1, 3);
  });

  it("scrolls at an edge only once the row is pulled towards it", async () => {
    const [, , last] = grips();
    const viewport = screen.getByRole("group", { name: "Waiting downloads" }).parentElement!;
    // jsdom does not scroll, so the position is only kept.
    Object.defineProperty(viewport, "scrollTop", { value: 0, writable: true });
    viewport.setAttribute("data-download-scroll", "");
    viewport.getBoundingClientRect = () => ({ left: 0, right: 400, top: 0, bottom: 150 }) as DOMRect;
    const frames = () => new Promise((done) => setTimeout(done, 80));

    fireEvent.pointerDown(last, at(130));
    fireEvent.pointerMove(last, at(133));
    await frames();
    expect(viewport.scrollTop).toBe(0);
    fireEvent.pointerMove(last, at(145));
    await frames();
    expect(viewport.scrollTop).toBeGreaterThan(0);
  });

  it("lets Escape call the drag off", () => {
    const [first] = grips();
    fireEvent.pointerDown(first, at(10));
    fireEvent.pointerMove(first, at(140));
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.pointerUp(first, at(140));
    expect(onChange).not.toHaveBeenCalled();
  });
});
