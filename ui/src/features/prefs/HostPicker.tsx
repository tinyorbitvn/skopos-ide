import {
  type KeyboardEvent,
  type Ref,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  Button,
  type PickerItem,
  PickerMenu,
  type PickerSection,
} from "../../design";
import { ChevronDown } from "../../design/icons";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { SshHostSource } from "../../ipc/generated/SshHostSource";
import type { SshHostSuggestion } from "../../ipc/generated/SshHostSuggestion";
import type { SshHostSuggestions } from "../../ipc/generated/SshHostSuggestions";
import styles from "./HostPicker.module.css";

/** What a picked row puts in the SSH dialog (host suggestions spec §5.3). */
export interface HostPick {
  host: string;
  /** Only a VS Code row that carries them sets these (spec D4). */
  user: string | null;
  port: number | null;
}

type HostList =
  | { status: "loading" }
  | { status: "ready"; suggestions: SshHostSuggestions }
  | { status: "failed"; message: string };

const SECTIONS: {
  source: SshHostSource;
  id: string;
  title: string;
  problem: string;
}[] = [
  {
    source: "sshConfig",
    id: "config",
    title: "From ~/.ssh/config",
    problem: "Could not read ~/.ssh/config",
  },
  {
    source: "vscode",
    id: "vscode",
    title: "Opened in VS Code",
    problem: "Could not read VS Code's recent list",
  },
];

function note(id: string, label: string, testId: string): PickerItem {
  return { id, label, disabled: true, testId, onSelect: () => {} };
}

/** A row's label, second line and hint (spec §5.2). */
function rowText(
  row: SshHostSuggestion,
): Pick<PickerItem, "label" | "description" | "hint"> {
  const hint = row.edition ?? undefined;
  const coder = row.coder;
  if (coder !== null) {
    if (coder.owner === null || coder.workspace === null) {
      return {
        label: `${row.host}…`,
        description: "Coder deployment: type owner--workspace after it",
        hint,
      };
    }
    const agent = coder.agent === null ? "" : `.${coder.agent}`;
    return {
      label: `${coder.owner}/${coder.workspace}${agent}`,
      description: coder.deployment,
      hint,
    };
  }
  if (row.user === null && row.port === null) return { label: row.host, hint };
  const user = row.user === null ? "" : `${row.user}@`;
  const port = row.port === null ? "" : `:${row.port}`;
  return { label: row.host, description: `${user}${row.host}${port}`, hint };
}

/** The list's sections (spec §5.2, §5.4); rows are numbered across both from 0. */
function hostSections(
  list: HostList,
  onPick: (pick: HostPick) => void,
): PickerSection[] {
  if (list.status === "loading") {
    return [
      {
        id: "loading",
        items: [note("loading", "Loading hosts", "tunnel-host-loading")],
      },
    ];
  }
  if (list.status === "failed") {
    return [
      {
        id: "failed",
        items: [note("failed", list.message, "tunnel-host-failed")],
      },
    ];
  }
  const { hosts, problems } = list.suggestions;
  let next = 0;
  const sections: PickerSection[] = [];
  for (const section of SECTIONS) {
    const items: PickerItem[] = [];
    for (const row of hosts.filter((r) => r.source === section.source)) {
      const n = next++;
      items.push({
        ...rowText(row),
        id: `${section.id}-${n}`,
        keywords: [row.host],
        testId: `tunnel-host-option-${n}`,
        onSelect: () =>
          onPick({ host: row.host, user: row.user, port: row.port }),
      });
    }
    const failed = problems.filter((p) => p.source === section.source);
    for (const [i, problem] of failed.entries()) {
      items.push(
        note(
          `${section.id}-problem-${i}`,
          `${section.problem}: ${problem.message}`,
          `tunnel-host-problem-${section.id}-${i}`,
        ),
      );
    }
    if (items.length > 0) {
      sections.push({ id: section.id, title: section.title, items });
    }
  }
  return sections;
}

/** Escape on the button or a row closes an open list; the search field closes it itself. */
function closeOnEscape(event: KeyboardEvent<HTMLDivElement>): void {
  if (event.key !== "Escape") return;
  const box = event.currentTarget;
  const button = box.querySelector<HTMLButtonElement>(
    '[data-testid="tunnel-host-picker"]',
  );
  const list = box.querySelector('[data-testid="tunnel-host-picker-list"]');
  if (button === null || list === null) return;
  event.preventDefault();
  button.click();
  button.focus();
}

/** The trigger; it tells the dialog when the list opens and closes. */
function HostButton(props: {
  open: boolean;
  onOpenChange(open: boolean): void;
  onClick(): void;
}) {
  const { open, onOpenChange } = props;
  useEffect(() => {
    onOpenChange(open);
  }, [open, onOpenChange]);
  useEffect(() => () => onOpenChange(false), [onOpenChange]);
  return (
    <Button
      size="sm"
      variant="secondary"
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={props.onClick}
      data-testid="tunnel-host-picker"
    >
      Choose a host
      <ChevronDown size={14} aria-hidden="true" />
    </Button>
  );
}

/**
 * `Choose a host` beside the SSH dialog's Host field (host suggestions spec §5.1). The list asks
 * the core each time it opens; an answer to an earlier open is dropped.
 */
export function HostPicker(props: {
  onPick(pick: HostPick): void;
  onOpenChange(open: boolean): void;
  /** The box that holds the button and the list. */
  ref?: Ref<HTMLDivElement>;
}) {
  const [list, setList] = useState<HostList>({ status: "loading" });
  const asked = useRef(0);

  async function load(): Promise<void> {
    asked.current += 1;
    const ask = asked.current;
    setList({ status: "loading" });
    try {
      const suggestions = await api.tunnelSshHosts();
      if (ask === asked.current) setList({ status: "ready", suggestions });
    } catch (error) {
      if (ask === asked.current) {
        setList({ status: "failed", message: failureMessage(error) });
      }
    }
  }

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the box only listens for the Escape that closes the list from its button or a row.
    <div ref={props.ref} onKeyDown={closeOnEscape}>
      <PickerMenu
        label="Hosts from ~/.ssh/config and VS Code"
        searchLabel="Filter hosts"
        sections={hostSections(list, props.onPick)}
        empty={(query) =>
          query === ""
            ? "No hosts in ~/.ssh/config and none opened in VS Code"
            : `No host matches "${query}"`
        }
        placeClassName={styles.list}
        width={360}
        testId="tunnel-host-picker-list"
        trigger={({ open, toggle }) => (
          <HostButton
            open={open}
            onOpenChange={props.onOpenChange}
            onClick={() => {
              if (!open) void load();
              toggle();
            }}
          />
        )}
      />
    </div>
  );
}
