import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { SshHostSuggestion } from "../../ipc/generated/SshHostSuggestion";
import type { SshHostSuggestions } from "../../ipc/generated/SshHostSuggestions";
import { flush, mockBackend } from "../../test/ipc";
import { HostPicker } from "./HostPicker";

function row(over: Partial<SshHostSuggestion>): SshHostSuggestion {
  return {
    host: "bastion",
    user: null,
    port: null,
    source: "sshConfig",
    edition: null,
    coder: null,
    ...over,
  };
}

const DEPLOYMENT = {
  deployment: "coder.example.com",
  owner: null,
  workspace: null,
  agent: null,
};

const HOSTS: SshHostSuggestions = {
  hosts: [
    row({ host: "bastion" }),
    row({ host: "coder-vscode.coder.example.com--", coder: DEPLOYMENT }),
    row({
      host: "coder-vscode.coder.example.com--alice--dev.main",
      source: "vscode",
      coder: { ...DEPLOYMENT, owner: "alice", workspace: "dev", agent: "main" },
    }),
    row({ host: "build.corp", user: "me", port: 2222, source: "vscode" }),
    row({ host: "lab", source: "vscode", edition: "Insiders" }),
  ],
  problems: [],
};

function show(answer: () => unknown) {
  const backend = mockBackend({ tunnel_ssh_hosts: answer });
  const onPick = vi.fn();
  const onOpenChange = vi.fn();
  render(<HostPicker onPick={onPick} onOpenChange={onOpenChange} />);
  return { backend, onPick, onOpenChange };
}

const trigger = () => screen.getByTestId("tunnel-host-picker");
const option = (n: number) => screen.getByTestId(`tunnel-host-option-${n}`);

async function open(): Promise<void> {
  fireEvent.click(trigger());
  await act(flush);
}

test("the list shows Loading hosts, then both sections with their rows", async () => {
  let answer: (value: SshHostSuggestions) => void = () => {};
  show(
    () =>
      new Promise<SshHostSuggestions>((resolve) => {
        answer = resolve;
      }),
  );
  expect(trigger().textContent).toBe("Choose a host");
  // The answer stays pending; the flush lets the call reach the handler.
  await open();
  expect(screen.getByTestId("tunnel-host-loading").textContent).toBe(
    "Loading hosts",
  );
  expect(
    screen
      .getByRole("dialog", { name: "Hosts from ~/.ssh/config and VS Code" })
      .getAttribute("data-testid"),
  ).toBe("tunnel-host-picker-list");
  await act(async () => {
    answer(HOSTS);
    await flush();
  });
  expect(screen.queryByTestId("tunnel-host-loading")).toBeNull();
  const config = screen.getByRole("group", { name: "From ~/.ssh/config" });
  const vscode = screen.getByRole("group", { name: "Opened in VS Code" });
  expect(within(config).getByTestId("tunnel-host-option-0").textContent).toBe(
    "bastion",
  );
  expect(within(config).getByTestId("tunnel-host-option-1").textContent).toBe(
    "coder-vscode.coder.example.com--…Coder deployment: type owner--workspace after it",
  );
  expect(within(vscode).getByTestId("tunnel-host-option-2").textContent).toBe(
    "alice/dev.maincoder.example.com",
  );
  expect(within(vscode).getByTestId("tunnel-host-option-3").textContent).toBe(
    "build.corpme@build.corp:2222",
  );
  expect(within(vscode).getByTestId("tunnel-host-option-4").textContent).toBe(
    "labInsiders",
  );
});

test("the filter matches the full host name, and a filter that matches nothing says so", async () => {
  show(() => HOSTS);
  await open();
  const search = screen.getByTestId("tunnel-host-picker-list-search");
  expect(search.getAttribute("aria-label")).toBe("Filter hosts");
  fireEvent.change(search, { target: { value: "example.com--alice" } });
  expect(option(2)).toBeTruthy();
  expect(screen.queryByTestId("tunnel-host-option-0")).toBeNull();
  fireEvent.change(search, { target: { value: "zzz" } });
  expect(screen.getByTestId("tunnel-host-picker-list-empty").textContent).toBe(
    'No host matches "zzz"',
  );
});

test("no hosts and no problems give the empty line", async () => {
  show(() => ({ hosts: [], problems: [] }));
  await open();
  expect(screen.getByTestId("tunnel-host-picker-list-empty").textContent).toBe(
    "No hosts in ~/.ssh/config and none opened in VS Code",
  );
});

test("a source with no rows and no problem shows no section", async () => {
  show(() => ({
    hosts: [row({ host: "lab", source: "vscode" })],
    problems: [],
  }));
  await open();
  expect(
    screen.queryByRole("group", { name: "From ~/.ssh/config" }),
  ).toBeNull();
  expect(
    within(
      screen.getByRole("group", { name: "Opened in VS Code" }),
    ).getByTestId("tunnel-host-option-0").textContent,
  ).toBe("lab");
});

test("a source that could not be read shows its problem in its section", async () => {
  show(() => ({
    hosts: [row({ host: "lab", source: "vscode" })],
    problems: [
      {
        source: "sshConfig",
        message: "~/.ssh/config.d/work: Permission denied (os error 13)",
      },
      {
        source: "vscode",
        message:
          "~/.config/Code/User/globalStorage/state.vscdb: file is not a database",
      },
    ],
  }));
  await open();
  const config = screen.getByRole("group", { name: "From ~/.ssh/config" });
  const problem = within(config).getByTestId("tunnel-host-problem-config-0");
  expect(problem.textContent).toBe(
    "Could not read ~/.ssh/config: ~/.ssh/config.d/work: Permission denied (os error 13)",
  );
  expect(problem.getAttribute("aria-disabled")).toBe("true");
  const vscode = screen.getByRole("group", { name: "Opened in VS Code" });
  expect(within(vscode).getByTestId("tunnel-host-option-0").textContent).toBe(
    "lab",
  );
  expect(
    within(vscode).getByTestId("tunnel-host-problem-vscode-0").textContent,
  ).toBe(
    "Could not read VS Code's recent list: ~/.config/Code/User/globalStorage/state.vscdb: file is not a database",
  );
});

test("a failed command shows its message as a row", async () => {
  show(() => {
    throw new Error("hosts unreadable");
  });
  await open();
  expect(screen.getByTestId("tunnel-host-failed").textContent).toContain(
    "hosts unreadable",
  );
});

test("picking a row passes its host, user and port, and closes the list", async () => {
  const { onPick } = show(() => HOSTS);
  await open();
  fireEvent.click(option(3));
  expect(onPick).toHaveBeenLastCalledWith({
    host: "build.corp",
    user: "me",
    port: 2222,
  });
  expect(screen.queryByTestId("tunnel-host-picker-list")).toBeNull();
  await open();
  fireEvent.click(option(1));
  expect(onPick).toHaveBeenLastCalledWith({
    host: "coder-vscode.coder.example.com--",
    user: null,
    port: null,
  });
});

test("the list asks again each time it opens and reports when it is open", async () => {
  const { backend, onOpenChange } = show(() => HOSTS);
  await open();
  expect(onOpenChange).toHaveBeenLastCalledWith(true);
  fireEvent.click(trigger());
  await act(flush);
  expect(onOpenChange).toHaveBeenLastCalledWith(false);
  await open();
  expect(backend.callsTo("tunnel_ssh_hosts")).toHaveLength(2);
});

test("Escape on a row or on the button closes the list and focuses the button", async () => {
  show(() => ({
    hosts: [],
    problems: [{ source: "sshConfig", message: "denied" }],
  }));
  await open();
  fireEvent.keyDown(screen.getByTestId("tunnel-host-problem-config-0"), {
    key: "Escape",
  });
  expect(screen.queryByTestId("tunnel-host-picker-list")).toBeNull();
  expect(document.activeElement).toBe(trigger());
  await open();
  fireEvent.keyDown(trigger(), { key: "Escape" });
  expect(screen.queryByTestId("tunnel-host-picker-list")).toBeNull();
  expect(document.activeElement).toBe(trigger());
});

test("a late answer from an earlier open is dropped", async () => {
  const answers: ((value: SshHostSuggestions) => void)[] = [];
  show(
    () =>
      new Promise<SshHostSuggestions>((resolve) => {
        answers.push(resolve);
      }),
  );
  fireEvent.click(trigger());
  fireEvent.click(trigger());
  fireEvent.click(trigger());
  await act(flush);
  expect(answers).toHaveLength(2);
  await act(async () => {
    answers[1]?.({ hosts: [row({ host: "second" })], problems: [] });
    await flush();
  });
  await act(async () => {
    answers[0]?.({ hosts: [row({ host: "first" })], problems: [] });
    await flush();
  });
  expect(option(0).textContent).toBe("second");
});
