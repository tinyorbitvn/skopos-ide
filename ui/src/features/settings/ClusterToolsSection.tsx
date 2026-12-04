import { useEffect, useState } from "react";
import { Button, Input, ProgressBar, Select } from "../../design";
import { Download } from "../../design/icons";
import { api } from "../../ipc/api";
import type { ClusterTools } from "../../ipc/generated/ClusterTools";
import type { ToolCheck } from "../../ipc/generated/ToolCheck";
import type { ToolChoice } from "../../ipc/generated/ToolChoice";
import type { ToolName } from "../../ipc/generated/ToolName";
import { isChecksumFailure, useHelm, versionKey } from "../../stores/helm";
import { inFlightText } from "../helm/toolView";
import styles from "./ClusterSettingsScreen.module.css";
import {
  choiceFrom,
  choiceValue,
  clusterMinorOf,
  defaultLabel,
  optionLabel,
  PATH_VALUE,
  rangeOf,
  supportHint,
} from "./toolChoice";

const TOOLS: ToolName[] = ["kubectl", "helm"];

/** What `choice` runs now; re-read after a download ends and 300 ms after typing stops. */
function useCheck(
  tool: ToolName,
  choice: ToolChoice,
  refresh: unknown,
): ToolCheck | null {
  const [check, setCheck] = useState<ToolCheck | null>(null);
  const key = JSON.stringify(choice);
  // biome-ignore lint/correctness/useExhaustiveDependencies: key stands for choice, refresh re-checks
  useEffect(() => {
    let live = true;
    const timer = setTimeout(() => {
      api.toolsCheckChoice(tool, choice).then(
        (c) => live && setCheck(c),
        () => live && setCheck(null),
      );
    }, 300);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [tool, key, refresh]);
  return check;
}

function ToolRow(props: {
  tool: ToolName;
  choice: ToolChoice;
  onChange(choice: ToolChoice): void;
  clusterVersion: string | null;
  pathError?: string;
}) {
  const { tool, choice } = props;
  const versions = useHelm((s) => s.tools.versions) ?? [];
  const mine = versions.filter((v) => v.tool === tool);
  const managed = choice.kind === "managed" ? choice.version : null;
  const progress = useHelm((s) =>
    managed === null
      ? undefined
      : s.tools.versionProgress[versionKey(tool, managed)],
  );
  const downloadVersion = useHelm((s) => s.downloadVersion);
  const cancelVersion = useHelm((s) => s.cancelVersion);
  const check = useCheck(tool, choice, progress?.phase);
  const defaultCheck = useCheck(tool, { kind: "default" }, null);
  const minor = clusterMinorOf(props.clusterVersion);
  const [path, setPath] = useState(choice.kind === "path" ? choice.path : "");
  const options = [
    { value: "default", label: defaultLabel(defaultCheck ?? undefined) },
    ...mine.map((v) => ({
      value: `managed:${v.version}`,
      label: optionLabel(v, minor),
    })),
    { value: PATH_VALUE, label: "Custom path…" },
  ];
  if (managed !== null && !mine.some((v) => v.version === managed)) {
    options.splice(1, 0, {
      value: `managed:${managed}`,
      label: `${managed} · managed`,
    });
  }
  const entry = mine.find((v) => v.version === managed);
  const inFlight =
    progress?.phase === "downloading" ||
    progress?.phase === "verifying" ||
    progress?.phase === "extracting";
  const notDownloaded =
    managed !== null && entry !== undefined && !entry.installed;
  const failure =
    progress?.phase === "failed" && progress.error?.code !== "Cancelled"
      ? isChecksumFailure(progress)
        ? "The checksum did not match, so the file was deleted. Try again."
        : `Could not download ${tool}: ${progress.error?.message ?? ""}`
      : null;
  let status: React.ReactNode = null;
  if (managed !== null && inFlight) {
    const { text, percent } = inFlightText(tool, managed, progress);
    status = (
      <span className={styles.toolStatus}>
        <ProgressBar
          label={text}
          value={percent}
          testId={`settings-tool-${tool}-progress`}
        />
        <Button
          size="sm"
          onClick={() => void cancelVersion(tool, managed)}
          data-testid={`settings-tool-${tool}-cancel`}
        >
          Cancel
        </Button>
      </span>
    );
  } else if (managed !== null && notDownloaded) {
    status = (
      <span className={styles.toolStatus}>
        {failure ? (
          <span
            className={styles.fieldError}
            data-testid={`settings-tool-${tool}-failure`}
          >
            {failure}
          </span>
        ) : (
          <span>Not downloaded</span>
        )}
        <Button
          size="sm"
          variant="primary"
          onClick={() => void downloadVersion(tool, managed)}
          data-testid={`settings-tool-${tool}-download`}
        >
          <Download size={14} aria-hidden="true" />
          {`Download ${managed}`}
        </Button>
      </span>
    );
  } else if (failure) {
    status = (
      <span
        className={styles.fieldError}
        data-testid={`settings-tool-${tool}-failure`}
      >
        {failure}
      </span>
    );
  } else if (check?.problem) {
    status = <span className={styles.fieldError}>{check.problem}</span>;
  } else if (check?.version) {
    status = <span>{`${check.version} · ready`}</span>;
  }
  const hint = supportHint(
    tool,
    check?.version ?? null,
    rangeOf(tool, check?.version ?? null, versions),
    props.clusterVersion,
  );
  return (
    <div className={styles.field} data-testid={`settings-tool-${tool}-row`}>
      <Select
        label={tool}
        value={choiceValue(choice)}
        options={options}
        onChange={(value) => props.onChange(choiceFrom(value, path))}
        testId={`settings-tool-${tool}`}
      />
      {choice.kind === "path" ? (
        <Input
          label="Path"
          help={`An absolute path to the ${tool} binary`}
          className={styles.mono}
          value={path}
          error={props.pathError}
          onChange={(e) => {
            setPath(e.target.value);
            props.onChange({ kind: "path", path: e.target.value });
          }}
          data-testid={`settings-tool-${tool}-path`}
        />
      ) : null}
      <p className={styles.sub} data-testid={`settings-tool-${tool}-status`}>
        {status}
      </p>
      {hint ? (
        <p
          className={styles.warning}
          data-testid={`settings-tool-${tool}-hint`}
        >
          {hint}
        </p>
      ) : null}
    </div>
  );
}

/** Cluster settings › Tools (cluster tools spec §5.1). */
export function ClusterToolsSection(props: {
  tools: ClusterTools;
  onChange(tools: ClusterTools): void;
  clusterVersion: string | null;
  errors: { kubectl?: string; helm?: string };
}) {
  const ensureTools = useHelm((s) => s.ensureTools);
  const loadVersions = useHelm((s) => s.loadVersions);
  useEffect(() => {
    void ensureTools();
    void loadVersions();
  }, [ensureTools, loadVersions]);
  return (
    <section className={styles.section} data-testid="settings-tools">
      <h2 className={styles.heading}>Tools</h2>
      <p className={styles.sub}>
        Used by this cluster's terminals, agent terminals and helm actions.
        Terminals opened before a change keep their tools
      </p>
      {TOOLS.map((tool) => (
        <ToolRow
          key={tool}
          tool={tool}
          choice={props.tools[tool]}
          clusterVersion={props.clusterVersion}
          pathError={props.errors[tool]}
          onChange={(choice) =>
            props.onChange({ ...props.tools, [tool]: choice })
          }
        />
      ))}
    </section>
  );
}
