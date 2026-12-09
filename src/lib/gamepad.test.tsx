import { render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { cancelHold, chooseOption, completeHold, startHold } from "./gamepad";

function Tile({ onAction, disabled = false }: { onAction: () => void; disabled?: boolean }) {
  return (
    <article data-pad-hold>
      <div role="button" tabIndex={0} aria-label="Tile" />
      <button type="button" data-pad-hold-action disabled={disabled} onClick={onAction}>
        Download
      </button>
    </article>
  );
}

function focusTile() {
  screen.getByLabelText("Tile").focus();
}

describe("holding X", () => {
  afterEach(() => cancelHold());

  it("presses the focused tile's action once held", () => {
    const onAction = vi.fn();
    render(<Tile onAction={onAction} />);
    focusTile();
    expect(startHold()).toBe(true);
    expect(document.querySelector("[data-pad-holding]")).not.toBeNull();
    expect(completeHold()).toBe(true);
    expect(onAction).toHaveBeenCalledTimes(1);
    expect(document.querySelector("[data-pad-holding]")).toBeNull();
  });

  it("does nothing when let go early", () => {
    const onAction = vi.fn();
    render(<Tile onAction={onAction} />);
    focusTile();
    startHold();
    cancelHold();
    expect(completeHold()).toBe(false);
    expect(onAction).not.toHaveBeenCalled();
  });

  it("does not start on a tile whose action is unavailable", () => {
    render(<Tile onAction={vi.fn()} disabled />);
    focusTile();
    expect(startHold()).toBe(false);
  });
});

describe("choosing a dropdown option", () => {
  it("reaches React's onChange", () => {
    function Sort() {
      const [value, setValue] = useState("title");
      return (
        <>
          <select aria-label="Sort by" value={value} onChange={(e) => setValue(e.target.value)}>
            <option value="title">Title</option>
            <option value="size">Size</option>
          </select>
          <p>Sorted by {value}</p>
        </>
      );
    }
    render(<Sort />);
    chooseOption(screen.getByLabelText<HTMLSelectElement>("Sort by"), "size");
    expect(screen.getByText("Sorted by size")).toBeTruthy();
  });

  it("leaves an unchanged value alone", () => {
    const onChange = vi.fn();
    render(
      <select aria-label="Pick" defaultValue="a" onChange={onChange}>
        <option value="a">A</option>
      </select>,
    );
    chooseOption(screen.getByLabelText<HTMLSelectElement>("Pick"), "a");
    expect(onChange).not.toHaveBeenCalled();
  });
});
