import type { GraphEdge } from "../../../ipc/generated/GraphEdge";
import type { GraphNamespace } from "../../../ipc/generated/GraphNamespace";
import type { GraphNode } from "../../../ipc/generated/GraphNode";
import type { PlatformBy } from "../../../ipc/generated/PlatformBy";
import { gedge, gnode, ns } from "../../../test/graph";
import { buildModel } from "../model";
import type { ArchInput } from "./architecture";

/**
 * The inputs of map layouts spec §11 and §13 for the Architecture tests. Test data only: no
 * product code imports this file.
 */
export interface ArchFixture {
  nodes: GraphNode[];
  edges: GraphEdge[];
  namespaces: GraphNamespace[];
  missing: string[];
}

export const IDS = {
  lb: "LoadBalancer//203.0.113.12",
  ingressClass: "IngressClass//nginx",
  storageClass: "StorageClass//standard",
  clusterRole: "ClusterRole//view",
  clusterBinding: "ClusterRoleBinding//web-view",
  ctrl: "Deployment/ingress-nginx/controller",
  ctrlRs: "ReplicaSet/ingress-nginx/controller-5f",
  ctrlPod: "Pod/ingress-nginx/controller-5f-x",
  ctrlSvc: "Service/ingress-nginx/controller",
  app: "Application/argocd/shop",
  argoServer: "Deployment/argocd/argocd-server",
  ingress: "Ingress/shop/web",
  service: "Service/shop/web",
  web: "Deployment/shop/web",
  webRs: "ReplicaSet/shop/web-7d9",
  podA: "Pod/shop/web-7d9-a",
  podB: "Pod/shop/web-7d9-b",
  hpa: "HorizontalPodAutoscaler/shop/web",
  db: "StatefulSet/shop/db",
  db0: "Pod/shop/db-0",
  db1: "Pod/shop/db-1",
  claim0: "PersistentVolumeClaim/shop/data-db-0",
  claim1: "PersistentVolumeClaim/shop/data-db-1",
  pv0: "PersistentVolume//pv-db-0",
  pv1: "PersistentVolume//pv-db-1",
  pvSpare: "PersistentVolume//pv-spare",
  config: "ConfigMap/shop/web-config",
  tls: "Secret/shop/web-tls",
  account: "ServiceAccount/shop/web",
  role: "Role/shop/web",
  roleBinding: "RoleBinding/shop/web",
  policy: "NetworkPolicy/shop/web",
  cron: "CronJob/shop/report",
  job: "Job/shop/report-1",
  jobPod: "Pod/shop/report-1-z",
} as const;

/** One record per namespace of `nodes`, plus `extra`: application unless `platform` names it. */
function records(
  nodes: GraphNode[],
  platform: Record<string, PlatformBy> = {},
  deployed: Record<string, string[]> = {},
  extra: GraphNamespace[] = [],
): GraphNamespace[] {
  const counts = new Map<string, number>();
  for (const n of nodes) {
    if (n.namespace !== "")
      counts.set(n.namespace, (counts.get(n.namespace) ?? 0) + 1);
  }
  return [
    ...[...counts.entries()].map(([name, count]) => ({
      ...ns(name, count),
      ...(platform[name]
        ? { role: "platform" as const, platformBy: platform[name] }
        : {}),
      deployedBy: deployed[name] ?? [],
    })),
    ...extra,
  ].sort((a, b) => a.namespace.localeCompare(b.namespace));
}

export function archInput(
  f: ArchFixture,
  over: Partial<ArchInput> = {},
): ArchInput {
  return {
    model: buildModel(f.nodes, f.edges),
    ids: f.nodes.map((n) => n.id),
    namespaces: f.namespaces,
    missing: f.missing,
    columns: 3,
    open: new Set(),
    keep: new Set(),
    ...over,
  };
}

/**
 * A shop behind an ingress-nginx load balancer, with a failing Pod, an autoscaler at its maximum,
 * a StatefulSet with a claim per Pod, a CronJob, RBAC and a policy; ingress-nginx and argocd are
 * platform namespaces, and an Argo CD Application deploys the shop.
 */
export function defaultCluster(): ArchFixture {
  const d = IDS;
  const nodes = [
    gnode(d.lb),
    gnode(d.ingressClass, {
      facts: [
        ["Controller", "k8s.io/ingress-nginx"],
        ["Default", "Yes"],
      ],
    }),
    gnode(d.storageClass, { facts: [["Default", "Yes"]] }),
    gnode(d.clusterRole),
    gnode(d.clusterBinding),
    gnode(d.ctrl),
    gnode(d.ctrlRs),
    gnode(d.ctrlPod),
    gnode(d.ctrlSvc),
    gnode(d.app),
    gnode(d.argoServer),
    gnode(d.ingress),
    gnode(d.service),
    gnode(d.web, { status: "warning", statusText: "1 of 2 available" }),
    gnode(d.webRs, { status: "warning" }),
    gnode(d.podA),
    gnode(d.podB, { status: "critical", statusText: "CrashLoopBackOff" }),
    gnode(d.hpa, {
      facts: [
        ["Target", "Deployment web"],
        ["Replicas", "3 (1–3)"],
        ["At maximum", "Yes"],
      ],
    }),
    gnode(d.db),
    gnode(d.db0),
    gnode(d.db1),
    gnode(d.claim0),
    gnode(d.claim1),
    gnode(d.pv0),
    gnode(d.pv1),
    gnode(d.pvSpare),
    gnode(d.config),
    gnode(d.tls),
    gnode(d.account),
    gnode(d.role),
    gnode(d.roleBinding),
    gnode(d.policy),
    gnode(d.cron),
    gnode(d.job, { status: "neutral" }),
    gnode(d.jobPod, { status: "neutral", statusText: "Completed" }),
  ];
  const edges = [
    gedge(d.lb, "routes", d.ingress),
    gedge(d.lb, "routes", d.ctrlSvc),
    gedge(d.ingress, "routes", d.service),
    gedge(d.ingress, "class", d.ingressClass),
    gedge(d.ingress, "tls", d.tls),
    gedge(d.ingressClass, "controller", d.ctrlSvc),
    gedge(d.service, "selects", d.podA),
    gedge(d.service, "selects", d.podB),
    gedge(d.web, "owns", d.webRs),
    gedge(d.webRs, "owns", d.podA),
    gedge(d.webRs, "owns", d.podB),
    gedge(d.podA, "mounts", d.config),
    gedge(d.podB, "mounts", d.config),
    gedge(d.podA, "runsAs", d.account),
    gedge(d.podB, "runsAs", d.account),
    gedge(d.hpa, "scales", d.web),
    gedge(d.db, "owns", d.db0),
    gedge(d.db, "owns", d.db1),
    gedge(d.db0, "claims", d.claim0),
    gedge(d.db1, "claims", d.claim1),
    gedge(d.claim0, "volume", d.pv0),
    gedge(d.claim1, "volume", d.pv1),
    gedge(d.claim0, "class", d.storageClass),
    gedge(d.claim1, "class", d.storageClass),
    gedge(d.pv0, "class", d.storageClass),
    gedge(d.pv1, "class", d.storageClass),
    gedge(d.pvSpare, "class", d.storageClass),
    gedge(d.roleBinding, "binds", d.account),
    gedge(d.roleBinding, "grants", d.role),
    gedge(d.clusterBinding, "binds", d.account),
    gedge(d.clusterBinding, "grants", d.clusterRole),
    gedge(d.policy, "selects", d.podA),
    gedge(d.policy, "selects", d.podB),
    gedge(d.cron, "owns", d.job),
    gedge(d.job, "owns", d.jobPod),
    gedge(d.ctrl, "owns", d.ctrlRs),
    gedge(d.ctrlRs, "owns", d.ctrlPod),
    gedge(d.ctrlSvc, "selects", d.ctrlPod),
    gedge(d.app, "manages", d.web),
    gedge(d.app, "manages", d.service),
  ];
  return {
    nodes,
    edges,
    namespaces: records(
      nodes,
      { argocd: "builtIn", "ingress-nginx": "builtIn" },
      { shop: [d.app] },
    ),
    missing: [],
  };
}

/** One Deployment with `n` Pods, the first `failing` of them CrashLoopBackOff (spec §13.5). */
export function bigOwner(n = 120, failing = 3): ArchFixture {
  const nodes = [gnode("Deployment/load/api"), gnode("ReplicaSet/load/api-6c")];
  const edges = [
    gedge("Deployment/load/api", "owns", "ReplicaSet/load/api-6c"),
  ];
  for (let i = 0; i < n; i++) {
    const id = `Pod/load/api-6c-${i}`;
    nodes.push(
      gnode(
        id,
        i < failing
          ? { status: "critical", statusText: "CrashLoopBackOff" }
          : {},
      ),
    );
    edges.push(gedge("ReplicaSet/load/api-6c", "owns", id));
  }
  return { nodes, edges, namespaces: records(nodes), missing: [] };
}

/** `n` application namespaces `team-01` …, each a Deployment with two Pods behind a Service. */
export function manyNamespaces(n = 24): ArchFixture {
  const nodes: GraphNode[] = [];
  const edges: GraphEdge[] = [];
  for (let i = 1; i <= n; i++) {
    const t = `team-${String(i).padStart(2, "0")}`;
    const [dep, rs, svc] = [
      `Deployment/${t}/api`,
      `ReplicaSet/${t}/api-1`,
      `Service/${t}/api`,
    ];
    nodes.push(gnode(dep), gnode(rs), gnode(svc));
    edges.push(gedge(dep, "owns", rs));
    for (const p of ["a", "b"]) {
      const pod = `Pod/${t}/api-1-${p}`;
      nodes.push(gnode(pod));
      edges.push(gedge(rs, "owns", pod), gedge(svc, "selects", pod));
    }
  }
  return { nodes, edges, namespaces: records(nodes), missing: [] };
}

const HIDDEN_KINDS = [
  "StorageClass",
  "PersistentVolume",
  "IngressClass",
  "ClusterRole",
  "ClusterRoleBinding",
];

/** The default cluster seen by an account that may not list the cluster-scoped kinds (spec §13.2). */
export function rbacMissing(): ArchFixture {
  const f = defaultCluster();
  const nodes = f.nodes
    .filter((n) => !HIDDEN_KINDS.includes(n.kind))
    .map((n) =>
      n.kind === "PersistentVolumeClaim"
        ? {
            ...n,
            facts: [["Volume", `pv-${n.name.slice(5)}`] as [string, string]],
          }
        : n,
    );
  const kept = new Set(nodes.map((n) => n.id));
  return {
    nodes,
    edges: f.edges.filter((e) => kept.has(e.from) && kept.has(e.to)),
    namespaces: f.namespaces,
    missing: [
      "storageclasses",
      "persistentvolumes",
      "ingressclasses",
      "clusterroles",
      "clusterrolebindings",
    ],
  };
}

/** The default cluster with a second Application deploying, with the first, into `shop-canary`. */
export function argoTwo(): ArchFixture {
  const f = defaultCluster();
  const canary = "Application/argocd/canary";
  const nodes = [
    ...f.nodes,
    gnode(canary),
    gnode("Deployment/shop-canary/web"),
  ];
  return {
    nodes,
    edges: [...f.edges, gedge(canary, "manages", "Deployment/shop-canary/web")],
    namespaces: records(
      nodes,
      { argocd: "builtIn", "ingress-nginx": "builtIn" },
      { shop: [IDS.app], "shop-canary": [IDS.app, canary] },
    ),
    missing: [],
  };
}

/**
 * Applications that live in an application namespace (`tools`): one deploys into `shop`, the
 * other into `tools` itself (Review Focus 3).
 */
export function argoInApp(): ArchFixture {
  const nodes = [
    gnode("Application/tools/shop"),
    gnode("Application/tools/self"),
    gnode("Deployment/tools/runner"),
    gnode("Deployment/shop/web"),
  ];
  return {
    nodes,
    edges: [
      gedge("Application/tools/shop", "manages", "Deployment/shop/web"),
      gedge("Application/tools/self", "manages", "Deployment/tools/runner"),
    ],
    namespaces: records(
      nodes,
      {},
      { shop: ["Application/tools/shop"], tools: ["Application/tools/self"] },
    ),
    missing: [],
  };
}

/**
 * The e2e map fixture's shape: an Entry of four items in two rows, config and RBAC in two
 * columns, and an Argo CD Application in an application namespace (`tools`) that sorts after the
 * namespace it deploys into, so at two columns its card sits in the row below.
 */
export function argoBelow(): ArchFixture {
  const s = (k: string, n: string) => `${k}/shop/${n}`;
  const app = "Application/tools/web";
  const nodes = [
    gnode("Service/alpha/api"),
    gnode(s("Ingress", "web")),
    gnode(s("Gateway", "edge")),
    gnode(s("HTTPRoute", "web")),
    gnode(s("Service", "web")),
    gnode(s("Deployment", "web")),
    gnode(s("ReplicaSet", "web-5b")),
    gnode(s("Pod", "web-5b-x")),
    gnode(s("ConfigMap", "web-config")),
    gnode(s("Secret", "web-secret")),
    gnode(s("ServiceAccount", "web")),
    gnode(s("Role", "web-leader")),
    gnode(s("RoleBinding", "web-leader")),
    gnode(s("PersistentVolumeClaim", "web-data")),
    gnode(app),
    gnode("AppProject/tools/shop"),
  ];
  const pod = s("Pod", "web-5b-x");
  return {
    nodes,
    edges: [
      gedge(s("Ingress", "web"), "routes", s("Service", "web")),
      gedge(s("Gateway", "edge"), "routes", s("HTTPRoute", "web")),
      gedge(s("HTTPRoute", "web"), "routes", s("Service", "web")),
      gedge(s("Service", "web"), "selects", pod),
      gedge(s("Deployment", "web"), "owns", s("ReplicaSet", "web-5b")),
      gedge(s("ReplicaSet", "web-5b"), "owns", pod),
      gedge(pod, "mounts", s("ConfigMap", "web-config")),
      gedge(pod, "env", s("Secret", "web-secret")),
      gedge(pod, "runsAs", s("ServiceAccount", "web")),
      gedge(pod, "claims", s("PersistentVolumeClaim", "web-data")),
      gedge(
        s("RoleBinding", "web-leader"),
        "binds",
        s("ServiceAccount", "web"),
      ),
      gedge(s("RoleBinding", "web-leader"), "grants", s("Role", "web-leader")),
      gedge(app, "manages", s("Deployment", "web")),
      gedge(app, "manages", s("Service", "web")),
      gedge(app, "project", "AppProject/tools/shop"),
    ],
    namespaces: records(nodes, {}, { shop: [app] }),
    missing: [],
  };
}

/** The default cluster with no load balancer implementation (spec §13.1). */
export function noLoadBalancer(): ArchFixture {
  const f = defaultCluster();
  return {
    ...f,
    nodes: f.nodes.filter((n) => n.kind !== "LoadBalancer"),
    edges: f.edges.filter((e) => e.from !== IDS.lb && e.rel !== "controller"),
  };
}

/**
 * A namespace of bare Pods, one with only a Service, and a record for a namespace with no node
 * (spec §13.3).
 */
export function bareAndLonely(): ArchFixture {
  const nodes = [
    gnode("Pod/scratch/debug-1"),
    gnode("Pod/scratch/debug-2"),
    gnode("Service/edge/api"),
  ];
  return {
    nodes,
    edges: [],
    namespaces: records(nodes, {}, {}, [ns("empty", 0)]),
    missing: [],
  };
}

/** A 63-character name. */
export const LONG = `ns-${"x".repeat(60)}`;

/** A namespace and a Deployment with 63-character names (spec §13.4). */
export function longNames(): ArchFixture {
  const dep = `Deployment/${LONG}/${LONG}`;
  const pod = `Pod/${LONG}/${LONG.slice(0, 50)}-a`;
  const nodes = [gnode(dep), gnode(pod)];
  return {
    nodes,
    edges: [gedge(dep, "owns", pod)],
    namespaces: records(nodes),
    missing: [],
  };
}

/** The default cluster with its application namespace left out: only platform namespaces are drawn. */
export function onlyPlatform(): ArchFixture {
  const f = defaultCluster();
  const app = (id: string) => id.split("/")[1] === "shop";
  return {
    nodes: f.nodes.filter((n) => !app(n.id)),
    edges: f.edges.filter((e) => !app(e.from) && !app(e.to)),
    namespaces: f.namespaces.filter((n) => n.namespace !== "shop"),
    missing: f.missing.filter((id) => !app(id)),
  };
}

/** An application namespace whose only objects are config. */
export function configOnly(): ArchFixture {
  const nodes = [
    gnode("ConfigMap/notes/settings"),
    gnode("Secret/notes/token"),
  ];
  return { nodes, edges: [], namespaces: records(nodes), missing: [] };
}

/**
 * One namespace of `n` Deployments, each with its ReplicaSet, two Pods, a Service and the Pods'
 * ConfigMap, Secret and ServiceAccount: a band whose own edges at rest need a wide gutter. With
 * `platform`, the namespace is a platform namespace.
 */
export function denseBand(n: number, platform = false): ArchFixture {
  const name = platform ? "mesh" : "shop";
  const nodes: GraphNode[] = [];
  const edges: GraphEdge[] = [];
  for (let i = 0; i < n; i++) {
    const app = `app-${String(i).padStart(2, "0")}`;
    const deploy = `Deployment/${name}/${app}`;
    const rs = `ReplicaSet/${name}/${app}-1`;
    const svc = `Service/${name}/${app}`;
    const uses = [
      ["mounts", `ConfigMap/${name}/${app}`],
      ["env", `Secret/${name}/${app}`],
      ["runsAs", `ServiceAccount/${name}/${app}`],
    ] as const;
    nodes.push(gnode(deploy), gnode(rs), gnode(svc));
    nodes.push(...uses.map(([, id]) => gnode(id)));
    edges.push(gedge(deploy, "owns", rs));
    for (const p of ["a", "b"]) {
      const pod = `Pod/${name}/${app}-1-${p}`;
      nodes.push(gnode(pod));
      edges.push(gedge(rs, "owns", pod), gedge(svc, "selects", pod));
      edges.push(...uses.map(([rel, id]) => gedge(pod, rel, id)));
    }
  }
  return {
    nodes,
    edges,
    namespaces: records(nodes, platform ? { [name]: "builtIn" } : {}),
    missing: [],
  };
}
