import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "../../design/Toast";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { ClusterSettings } from "../../ipc/generated/ClusterSettings";
import type { GraphNamespace } from "../../ipc/generated/GraphNamespace";
import type { NamespaceRole } from "../../ipc/generated/NamespaceRole";

/** What the `Namespace actions` menu does (map layouts spec §5.5). */
export type RoleAction = "platform" | "application" | "default";

/** The cluster's `platformNamespaces` and `applicationNamespaces` (spec §4.6). */
export interface RoleLists {
  platform: string[];
  application: string[];
}

export interface NamespaceMenuActions {
  /** Null until the settings are read. */
  lists: RoleLists | null;
  act(namespace: string, action: RoleAction): Promise<void>;
}

// A settings file from before these fields reads them as empty lists (serde defaults).
const listsOf = (s: ClusterSettings): RoleLists => ({
  platform: s.platformNamespaces,
  application: s.applicationNamespaces,
});

/** The lists after `action` on `namespace`. */
export function nextLists(
  lists: RoleLists,
  namespace: string,
  action: RoleAction,
): RoleLists {
  const platform = lists.platform.filter((n) => n !== namespace);
  const application = lists.application.filter((n) => n !== namespace);
  if (action === "platform") platform.push(namespace);
  if (action === "application") application.push(namespace);
  return { platform, application };
}

/** The records with each saved role that no snapshot shows yet; the same array when none waits. */
export function withRole(
  records: readonly GraphNamespace[],
  pending: ReadonlyMap<string, NamespaceRole>,
): readonly GraphNamespace[] {
  if (pending.size === 0) return records;
  return records.map((r) => {
    const role = pending.get(r.namespace);
    if (role === undefined) return r;
    return { ...r, role, platformBy: role === "platform" ? "setting" : null };
  });
}

/**
 * The namespace records to draw and the namespace menu's actions for one cluster. A save reads
 * the settings afresh, changes the two lists and writes them back; the graph hub rebuilds on that
 * change (spec §4.6), and the new role is drawn until a snapshot carries it.
 */
export function useNamespaceRoles(
  clusterId: string,
  records: readonly GraphNamespace[],
): { namespaces: readonly GraphNamespace[]; menu: NamespaceMenuActions } {
  const [lists, setLists] = useState<RoleLists | null>(null);
  const [pending, setPending] = useState<ReadonlyMap<string, NamespaceRole>>(
    () => new Map(),
  );

  useEffect(() => {
    let live = true;
    setLists(null);
    api.clusterSettingsGet(clusterId).then(
      (s) => live && setLists(listsOf(s)),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [clusterId]);

  // A snapshot that shows a saved role ends its wait.
  useEffect(() => {
    setPending((p) => {
      if (p.size === 0) return p;
      const next = new Map(p);
      for (const [namespace, role] of p) {
        const rec = records.find((r) => r.namespace === namespace);
        if (rec === undefined || rec.role === role) next.delete(namespace);
      }
      return next.size === p.size ? p : next;
    });
  }, [records]);

  const act = useCallback(
    async (namespace: string, action: RoleAction) => {
      try {
        const settings = await api.clusterSettingsGet(clusterId);
        const next = nextLists(listsOf(settings), namespace, action);
        await api.clusterSettingsSet(clusterId, {
          ...settings,
          platformNamespaces: next.platform,
          applicationNamespaces: next.application,
        });
        setLists(next);
        setPending((p) => {
          const n = new Map(p);
          // The default rule's role comes from the next snapshot; an earlier wait ends here.
          if (action === "default") n.delete(namespace);
          else n.set(namespace, action);
          return n;
        });
      } catch (e) {
        toast.error(
          `Could not change how the map draws ${namespace}`,
          failureMessage(e),
        );
      }
    },
    [clusterId],
  );

  const namespaces = useMemo(
    () => withRole(records, pending),
    [records, pending],
  );
  const menu = useMemo(() => ({ lists, act }), [lists, act]);
  return { namespaces, menu };
}
