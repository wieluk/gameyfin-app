import { expect, it } from "vitest";

import { programLabel } from "./platform";

it("names a Mac app by the app, and leaves other programs as they are", () => {
  expect(programLabel("Hades.app/Contents/MacOS/Hades")).toBe("Hades.app");
  expect(programLabel("Extras/My Game.app/Contents/MacOS/run")).toBe("Extras/My Game.app");
  expect(programLabel("Contents/MacOS/Hades")).toBe("Hades");
  expect(programLabel("bin/game.exe")).toBe("bin/game.exe");
});
