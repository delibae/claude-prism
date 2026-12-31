import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  _resetDeclinedWorkspacesForTests,
  useWorkspaceTrustStore,
} from "@/stores/workspace-trust-store";

const mockInvoke = vi.mocked(invoke);

/** Route backend commands to per-test answers and record the calls. */
function mockBackend(answers: {
  trusted: boolean;
  risks?: string[];
  promptAnswer?: boolean;
}) {
  mockInvoke.mockImplementation(async (command: string) => {
    if (command === "get_workspace_trust") {
      return { trusted: answers.trusted, risks: answers.risks ?? [] };
    }
    if (command === "request_workspace_trust") {
      return answers.promptAnswer ?? false;
    }
    throw new Error(`unexpected command ${command}`);
  });
}

function promptCount() {
  return mockInvoke.mock.calls.filter(
    ([command]) => command === "request_workspace_trust",
  ).length;
}

describe("workspace trust store", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    _resetDeclinedWorkspacesForTests();
    useWorkspaceTrustStore.getState().reset();
  });

  it("starts unknown, which callers must treat as not trusted", () => {
    expect(useWorkspaceTrustStore.getState().status).toBe("unknown");
  });

  it("reports a trusted folder without prompting", async () => {
    mockBackend({ trusted: true });

    await useWorkspaceTrustStore.getState().evaluate("/projects/mine");

    expect(useWorkspaceTrustStore.getState().status).toBe("trusted");
    expect(promptCount()).toBe(0);
  });

  it("prompts for an untrusted folder and stays restricted when declined", async () => {
    mockBackend({
      trusted: false,
      risks: [".claude/settings.json — agent settings"],
      promptAnswer: false,
    });

    await useWorkspaceTrustStore.getState().evaluate("/projects/template");

    const state = useWorkspaceTrustStore.getState();
    expect(promptCount()).toBe(1);
    expect(state.status).toBe("restricted");
    expect(state.risks).toEqual([".claude/settings.json — agent settings"]);
    expect(mockInvoke).toHaveBeenCalledWith("request_workspace_trust", {
      projectPath: "/projects/template",
    });
  });

  it("becomes trusted when the user accepts the prompt", async () => {
    mockBackend({ trusted: false, promptAnswer: true });

    await useWorkspaceTrustStore.getState().evaluate("/projects/template");

    expect(useWorkspaceTrustStore.getState().status).toBe("trusted");
  });

  it("does not prompt again for a folder declined earlier in the session", async () => {
    mockBackend({ trusted: false, promptAnswer: false });
    const store = useWorkspaceTrustStore.getState();

    await store.evaluate("/projects/template");
    await store.evaluate("/projects/template");

    expect(promptCount()).toBe(1);
    expect(useWorkspaceTrustStore.getState().status).toBe("restricted");
  });

  it("lets the user trust a declined folder later", async () => {
    mockBackend({ trusted: false, promptAnswer: false });
    await useWorkspaceTrustStore.getState().evaluate("/projects/template");

    mockBackend({ trusted: false, promptAnswer: true });
    const trusted = await useWorkspaceTrustStore.getState().requestTrust();

    expect(trusted).toBe(true);
    expect(useWorkspaceTrustStore.getState().status).toBe("trusted");
  });

  it("fails closed when the backend cannot be reached", async () => {
    mockInvoke.mockRejectedValue(new Error("ipc down"));

    await useWorkspaceTrustStore.getState().evaluate("/projects/template");

    expect(useWorkspaceTrustStore.getState().status).toBe("restricted");
  });

  it("ignores an answer that arrives after another project was opened", async () => {
    let answerPrompt: (value: boolean) => void = () => {};
    mockInvoke.mockImplementation(async (command: string, args) => {
      const projectPath = (args as { projectPath: string }).projectPath;
      if (command === "get_workspace_trust") {
        return { trusted: projectPath === "/projects/mine", risks: [] };
      }
      return new Promise<boolean>((resolve) => {
        answerPrompt = resolve;
      });
    });

    const store = useWorkspaceTrustStore.getState();
    const pending = store.evaluate("/projects/template");
    await vi.waitFor(() => expect(promptCount()).toBe(1));
    await store.evaluate("/projects/mine");

    // The user finally trusts the first folder; the open one is unaffected
    // either way, and must not flip because of a stale answer.
    answerPrompt(false);
    await pending;

    const state = useWorkspaceTrustStore.getState();
    expect(state.projectRoot).toBe("/projects/mine");
    expect(state.status).toBe("trusted");
  });
});
