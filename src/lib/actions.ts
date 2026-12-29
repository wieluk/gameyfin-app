/** What can be done with a game in each state, so the tile, dialog and lists always agree. */

import { backend } from "./backend";
import type { GameState, LibraryEntry } from "@/types";

/** For an action the chooser resolves, or one that cannot be pressed. */
const noop = async () => {};

/** What to call a failure, by the step that failed. */
export const STAGE_FAILURE = {
  download: "Download failed",
  extract: "Extract failed",
  install: "Install failed",
  launch: "Launch failed",
} as const;

interface PrimaryAction {
  label: string;
  icon: "play" | "download" | "installed";
  /** Nothing to do, the game is mid-transfer or already running. */
  disabled: boolean;
  run: (gameId: number) => Promise<void>;
}

const waiting = (label: string, icon: PrimaryAction["icon"]): PrimaryAction => ({
  label,
  icon,
  disabled: true,
  run: noop,
});

const PLAY: PrimaryAction = { label: "Play", icon: "play", disabled: false, run: backend.launch };
const PLAY_ELEVATED: PrimaryAction = { ...PLAY, label: "Run as administrator", run: backend.launchElevated };

export function primaryAction(state: GameState): PrimaryAction {
  switch (state.kind) {
    case "installed":
      // Setting up a prefix, or running an installer: installed, just not startable yet.
      if (state.busy && state.busy.kind !== "failed") {
        return waiting(state.busy.kind === "preparing" ? "Setting up…" : "Installing…", "play");
      }
      // A refused setup leaves the game playable; only a refused start needs the other button.
      return state.busy?.stage === "launch" && state.busy.elevationRequired ? PLAY_ELEVATED : PLAY;
    case "running":
      return waiting("Running", "play");
    // These need the chooser (see `needsChooser`). Only an archive is extracted first.
    case "downloaded":
      return {
        label: state.extractable ? "Extract" : "Install",
        icon: "installed",
        disabled: false,
        run: noop,
      };
    case "extracted":
      return { label: "Install", icon: "installed", disabled: false, run: noop };
    case "downloading":
      return waiting("Downloading…", "download");
    case "queued":
      return waiting("Queued", "download");
    case "paused":
      return { label: "Resume", icon: "download", disabled: false, run: backend.startDownload };
    case "extracting":
      return waiting("Extracting…", "installed");
    case "installing":
      return waiting("Installing…", "installed");
    case "failed":
      // Retries the step that failed. A launch failure offers Play, not a download.
      if (state.stage === "launch") {
        return state.elevationRequired ? PLAY_ELEVATED : PLAY;
      }
      return {
        label: `Retry ${state.stage}`,
        icon: state.stage === "download" ? "download" : "installed",
        disabled: false,
        run: state.stage === "download" ? backend.startDownload : noop,
      };
    default:
      return { label: "Download", icon: "download", disabled: false, run: backend.startDownload };
  }
}

/** Whether the primary action needs the chooser rather than running directly. */
export function needsChooser(state: GameState): boolean {
  return (
    state.kind === "downloaded" ||
    state.kind === "extracted" ||
    (state.kind === "failed" && state.stage !== "download" && state.stage !== "launch")
  );
}

/** Why the last step failed. An installed game keeps its state and carries the failure in it. */
export function failureMessage(state: GameState): string | null {
  if (state.kind === "failed") return state.message;
  return state.kind === "installed" && state.busy?.kind === "failed" ? state.busy.message : null;
}

export function isInstalled(entry: Pick<LibraryEntry, "state">): boolean {
  // A game that failed to start is still installed, and its fix is not in Downloads.
  return (
    entry.state.kind === "installed" ||
    entry.state.kind === "running" ||
    (entry.state.kind === "failed" && entry.state.stage === "launch")
  );
}

/** The installed files a row needs, also after a failed launch, whose state carries few of them. */
export function installedFiles(state: GameState): {
  path: string | null;
  executable: string | null;
  setupCandidates: string[];
  stagingSetups: string[];
  stagingPresent: boolean;
} {
  const none = {
    path: null,
    executable: null,
    setupCandidates: [],
    stagingSetups: [],
    stagingPresent: false,
  };
  if (state.kind === "installed") {
    return {
      path: state.path,
      executable: state.executable ?? null,
      setupCandidates: state.setupCandidates ?? [],
      stagingSetups: state.stagingSetups ?? [],
      stagingPresent: Boolean(state.stagingPresent),
    };
  }
  if (state.kind === "failed" && state.stage === "launch") {
    return { ...none, path: state.path ?? null, executable: state.executable ?? null };
  }
  return none;
}

/** Whether there is something of this game to use offline. Narrower than `isInDownloads`. */
export function isLocal(entry: LibraryEntry): boolean {
  if (entry.state.kind === "failed") return entry.state.stage === "launch";
  return ["installed", "running", "downloaded", "extracted"].includes(entry.state.kind);
}

/** A download that is neither running nor finished. One that failed to install is finished. */
export function isStopped({ state }: LibraryEntry): boolean {
  return state.kind === "paused" || (state.kind === "failed" && state.stage === "download");
}

/** In the Downloads list: anything not yet a finished install. */
export function isInDownloads(entry: LibraryEntry): boolean {
  // A launch failure is the exception: getting there means the install finished.
  if (entry.state.kind === "failed") return entry.state.stage !== "launch";
  return [
    "queued",
    "downloading",
    "paused",
    "downloaded",
    "extracting",
    "extracted",
    "installing",
    "preparing",
  ].includes(entry.state.kind);
}
