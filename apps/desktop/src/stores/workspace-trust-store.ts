import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { createLogger } from "@/lib/debug/logger";

const log = createLogger("workspace-trust");

interface WorkspaceTrustInfo {
  trusted: boolean;
  risks: string[];
}

/**
 * - `unknown`: not evaluated yet (treated as restricted by the backend).
 * - `trusted`: the user trusts this folder; project settings, hooks and the
 *   project `.venv` are active.
 * - `restricted`: the folder is not trusted; the assistant cannot run
 *   commands and project-level configuration is ignored.
 */
export type WorkspaceTrustStatus = "unknown" | "trusted" | "restricted";

interface WorkspaceTrustState {
  projectRoot: string | null;
  status: WorkspaceTrustStatus;
  /** Project content that could run code once the folder is trusted. */
  risks: string[];

  /** Check the folder and, the first time it is seen untrusted, ask the user. */
  evaluate: (projectRoot: string) => Promise<void>;
  /** Show the trust prompt for the current project. Resolves to the outcome. */
  requestTrust: () => Promise<boolean>;
  reset: () => void;
}

// Folders the user already declined to trust in this app session. They are
// not asked again on every open; the restricted-mode notice offers the prompt.
const declinedThisSession = new Set<string>();

export const useWorkspaceTrustStore = create<WorkspaceTrustState>(
  (set, get) => ({
    projectRoot: null,
    status: "unknown",
    risks: [],

    evaluate: async (projectRoot: string) => {
      set({ projectRoot, status: "unknown", risks: [] });
      const isCurrent = () => get().projectRoot === projectRoot;

      let info: WorkspaceTrustInfo;
      try {
        info = await invoke<WorkspaceTrustInfo>("get_workspace_trust", {
          projectPath: projectRoot,
        });
      } catch (err) {
        log.error("Failed to read workspace trust", { error: String(err) });
        if (isCurrent()) set({ status: "restricted" });
        return;
      }
      if (!isCurrent()) return;

      if (info.trusted) {
        set({ status: "trusted", risks: info.risks });
        return;
      }
      set({ risks: info.risks });

      if (declinedThisSession.has(projectRoot)) {
        set({ status: "restricted" });
        return;
      }
      await get().requestTrust();
    },

    requestTrust: async () => {
      const projectRoot = get().projectRoot;
      if (!projectRoot) return false;
      const isCurrent = () => get().projectRoot === projectRoot;

      let trusted = false;
      try {
        trusted = await invoke<boolean>("request_workspace_trust", {
          projectPath: projectRoot,
        });
      } catch (err) {
        log.error("Workspace trust prompt failed", { error: String(err) });
      }

      if (trusted) {
        declinedThisSession.delete(projectRoot);
      } else {
        declinedThisSession.add(projectRoot);
      }
      if (isCurrent()) {
        set({ status: trusted ? "trusted" : "restricted" });
      }
      return trusted;
    },

    reset: () => set({ projectRoot: null, status: "unknown", risks: [] }),
  }),
);

/** Test helper: forget which folders were declined in this session. */
export function _resetDeclinedWorkspacesForTests() {
  declinedThisSession.clear();
}
