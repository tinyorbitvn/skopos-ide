import { useContext } from "react";
import { Link } from "react-router";
import {
  Badge,
  type Column,
  DataTable,
  ErrorNotice,
  Spinner,
} from "../../design";
import type { NodePodsView } from "../../features/metrics/useNodePodsUsage";
import { useNodePods, useResourceList } from "../../stores/resources";
import { useColumnWidths } from "../../stores/uiState";
import { DrawerLinkContext } from "../detail/links";
import { nodePodColumns, usageNotes } from "../nodes/podUsage";
import usageStyles from "../nodes/podUsage.module.css";
import type { KubeObject } from "../objects";
import { PODS } from "../refs";
import { podStatus, podSummary } from "./pod";
import styles from "./workloads.module.css";

function podHref(clusterId: string, pod: KubeObject): string {
  const key = `${pod.metadata.namespace ?? ""}/${pod.metadata.name}`;
  return `/cluster/${encodeURIComponent(clusterId)}/r/core/pods?object=${encodeURIComponent(key)}`;
}

/**
 * The pods of a cluster that `match` accepts, optionally within one namespace. With
 * `node`, only the Pods bound to that node are asked for, in every namespace; with `node`
 * and `usage` (the Node drawer), the Node column gives way to CPU, Memory, Disk and GPU, and
 * notes above the table say when usage is missing and why.
 */
export function PodList(props: {
  clusterId: string;
  match(pod: KubeObject): boolean;
  namespace?: string;
  node?: string;
  usage?: NodePodsView;
}) {
  const { clusterId, match, namespace, node } = props;
  const usage = node === undefined ? undefined : props.usage;
  const podWidths = useColumnWidths(
    usage ? "#detail-node-pods" : "#detail-pods",
  );
  const listed = useResourceList(
    clusterId,
    node === undefined ? PODS : null,
    namespace ? [namespace] : undefined,
  );
  const onNode = useNodePods(clusterId, node ?? null);
  const list = node === undefined ? listed : onNode;
  const drawer = useContext(DrawerLinkContext);

  if (list.status === "forbidden" || list.status === "notServed") {
    return (
      <ErrorNotice
        title="Pods cannot be listed"
        message={list.message ?? "Pods are not available."}
      />
    );
  }
  if (list.loading) {
    return (
      <div data-testid="detail-pods-loading">
        <Spinner label="Loading pods" />
      </div>
    );
  }

  const rows = list.items.filter(
    (pod) =>
      (namespace === undefined || pod.metadata.namespace === namespace) &&
      match(pod),
  );
  const columns: Column<KubeObject>[] = [
    {
      id: "name",
      header: "Name",
      sortValue: (p) => p.metadata.name,
      render: (p) =>
        drawer ? (
          <button
            type="button"
            className={styles.linkButton}
            onClick={() =>
              drawer.open({
                group: "",
                plural: "pods",
                namespace: p.metadata.namespace ?? null,
                name: p.metadata.name,
              })
            }
          >
            {p.metadata.name}
          </button>
        ) : (
          <Link className={styles.link} to={podHref(clusterId, p)}>
            {p.metadata.name}
          </Link>
        ),
    },
    {
      id: "status",
      header: "Status",
      sortValue: (p) => podSummary(p).status,
      render: (p) => {
        const { label, tone } = podStatus(p);
        return <Badge tone={tone}>{label}</Badge>;
      },
    },
    {
      id: "ready",
      header: "Ready",
      render: (p) => podSummary(p).ready,
    },
    {
      id: "restarts",
      header: "Restarts",
      sortValue: (p) => podSummary(p).restarts,
      render: (p) => String(podSummary(p).restarts),
    },
    {
      id: "node",
      header: "Node",
      sortValue: (p) => p.spec?.nodeName ?? "",
      render: (p) => p.spec?.nodeName ?? "-",
    },
  ];
  const table = (
    <DataTable
      {...podWidths}
      testId="detail-pods"
      rows={rows}
      columns={usage ? nodePodColumns(columns, usage) : columns}
      rowKey={(p) => `${p.metadata.namespace ?? ""}/${p.metadata.name}`}
      empty={<p className={styles.muted}>No pods.</p>}
    />
  );
  if (!usage) return table;
  return (
    <>
      {usageNotes(usage, node ?? "").map((note) => (
        <p
          key={note}
          className={usageStyles.note}
          data-testid="detail-pods-usage-note"
        >
          {note}
        </p>
      ))}
      <div className={usageStyles.scroll}>{table}</div>
    </>
  );
}
