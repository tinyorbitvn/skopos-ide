import type { GraphEdge } from "../../../ipc/generated/GraphEdge";
import type { GraphNamespace } from "../../../ipc/generated/GraphNamespace";
import type { GraphNode } from "../../../ipc/generated/GraphNode";
import type { PlatformBy } from "../../../ipc/generated/PlatformBy";
import { gedge, gnode, ns } from "../../../test/graph";
import { buildModel } from "../model";
import type { ArchInput } from "./architecture";

/**
 * The inputs of map layouts spec §11 and §13 for the parts layouts' tests (Architecture, Lanes,
 * Grouped). Test data only: no product code imports this file.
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

/** `bigOwner` and a second owner under it (`zz`, one Pod): a row below a folded one. */
export function twoOwners(): ArchFixture {
  const f = bigOwner();
  const nodes = [
    ...f.nodes,
    gnode("Deployment/load/zz"),
    gnode("ReplicaSet/load/zz-1"),
    gnode("Pod/load/zz-1-a"),
  ];
  return {
    nodes,
    edges: [
      ...f.edges,
      gedge("Deployment/load/zz", "owns", "ReplicaSet/load/zz-1"),
      gedge("ReplicaSet/load/zz-1", "owns", "Pod/load/zz-1-a"),
    ],
    namespaces: records(nodes),
    missing: [],
  };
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

/**
 * The cluster row's channels at density `n`: `n` Ingresses on one IngressClass, `n` claims each
 * bound to its own PersistentVolume of one StorageClass, and a ClusterRoleBinding per
 * ServiceAccount, all into one namespace (`data`).
 */
export function denseCluster(n: number): ArchFixture {
  const [cls, sc, role] = [
    "IngressClass//nginx",
    "StorageClass//fast",
    "ClusterRole//edit",
  ];
  const nodes: GraphNode[] = [gnode(cls), gnode(sc), gnode(role)];
  const edges: GraphEdge[] = [];
  for (let i = 0; i < n; i++) {
    const k = String(i).padStart(2, "0");
    const [ing, svc, claim, pv, sa, crb] = [
      `Ingress/data/web-${k}`,
      `Service/data/web-${k}`,
      `PersistentVolumeClaim/data/vol-${k}`,
      `PersistentVolume//pv-data-${k}`,
      `ServiceAccount/data/sa-${k}`,
      `ClusterRoleBinding//sa-${k}`,
    ];
    nodes.push(...[ing, svc, claim, pv, sa, crb].map((id) => gnode(id)));
    edges.push(
      gedge(ing, "class", cls),
      gedge(ing, "routes", svc),
      gedge(claim, "volume", pv),
      gedge(claim, "class", sc),
      gedge(pv, "class", sc),
      gedge(crb, "binds", sa),
      gedge(crb, "grants", role),
    );
  }
  return { nodes, edges, namespaces: records(nodes), missing: [] };
}

/**
 * Links between namespaces: a Gateway in `edge` routes an HTTPRoute in `shop`, a RoleBinding in
 * `ops` binds a ServiceAccount in `shop`, and an Application in `argocd` with no destination
 * record manages a Deployment in `shop`.
 */
export function crossNamespaces(): ArchFixture {
  const loose = "Application/argocd/loose";
  const nodes = [
    gnode("Gateway/edge/public"),
    gnode("HTTPRoute/shop/web"),
    gnode("Service/shop/web"),
    gnode("Deployment/shop/web"),
    gnode("ReplicaSet/shop/web-1"),
    gnode("Pod/shop/web-1-a"),
    gnode("ServiceAccount/shop/web"),
    gnode("RoleBinding/ops/read"),
    gnode("ClusterRole//view"),
    gnode(loose),
  ];
  return {
    nodes,
    edges: [
      gedge("Gateway/edge/public", "routes", "HTTPRoute/shop/web"),
      gedge("HTTPRoute/shop/web", "routes", "Service/shop/web"),
      gedge("Service/shop/web", "selects", "Pod/shop/web-1-a"),
      gedge("Deployment/shop/web", "owns", "ReplicaSet/shop/web-1"),
      gedge("ReplicaSet/shop/web-1", "owns", "Pod/shop/web-1-a"),
      gedge("Pod/shop/web-1-a", "runsAs", "ServiceAccount/shop/web"),
      gedge("RoleBinding/ops/read", "binds", "ServiceAccount/shop/web"),
      gedge("RoleBinding/ops/read", "grants", "ClusterRole//view"),
      gedge(loose, "manages", "Deployment/shop/web"),
    ],
    namespaces: records(nodes, { argocd: "builtIn" }),
    missing: [],
  };
}

/**
 * Two platform namespaces side by side on the Platform shelf (`gw-a`, `gw-b`), each with `n`
 * Gateways routing their own HTTPRoute in `shop`: `n` runs up each shelf slot's gap at once.
 */
export function platformFan(n: number): ArchFixture {
  const nodes: GraphNode[] = [gnode("Service/shop/web")];
  const edges: GraphEdge[] = [];
  for (const ns of ["gw-a", "gw-b"]) {
    for (let i = 0; i < n; i++) {
      const gw = `Gateway/${ns}/g-${String(i).padStart(2, "0")}`;
      const route = `HTTPRoute/shop/${ns}-${String(i).padStart(2, "0")}`;
      nodes.push(gnode(gw), gnode(route));
      edges.push(
        gedge(gw, "routes", route),
        gedge(route, "routes", "Service/shop/web"),
      );
    }
  }
  return {
    nodes,
    edges,
    namespaces: records(nodes, { "gw-a": "builtIn", "gw-b": "builtIn" }),
    missing: [],
  };
}

/** An Application that deploys an application namespace (`web`) and a platform one (`monitoring`). */
export function argoMixed(): ArchFixture {
  const app = "Application/argocd/stack";
  const nodes = [
    gnode(app),
    gnode("Deployment/argocd/argocd-server"),
    gnode("Deployment/web/api"),
    gnode("DaemonSet/monitoring/agent"),
  ];
  return {
    nodes,
    edges: [
      gedge(app, "manages", "Deployment/web/api"),
      gedge(app, "manages", "DaemonSet/monitoring/agent"),
    ],
    namespaces: records(
      nodes,
      { argocd: "builtIn", monitoring: "builtIn" },
      { web: [app], monitoring: [app] },
    ),
    missing: [],
  };
}

/**
 * Applications whose destinations meet: `front` and `back` both deploy `shop`, `one` deploys
 * `alpha` and `beta`, `two` deploys `beta` and `gamma`.
 */
export function argoShared(): ArchFixture {
  const a = (n: string) => `Application/argocd/${n}`;
  const nodes = [
    ...["front", "back", "one", "two"].map((n) => gnode(a(n))),
    gnode("Deployment/shop/front"),
    gnode("Deployment/shop/back"),
    gnode("Deployment/alpha/api"),
    gnode("Deployment/beta/api"),
    gnode("Deployment/gamma/api"),
  ];
  return {
    nodes,
    edges: [
      gedge(a("front"), "manages", "Deployment/shop/front"),
      gedge(a("back"), "manages", "Deployment/shop/back"),
      gedge(a("one"), "manages", "Deployment/alpha/api"),
      gedge(a("one"), "manages", "Deployment/beta/api"),
      gedge(a("two"), "manages", "Deployment/gamma/api"),
    ],
    namespaces: records(
      nodes,
      { argocd: "builtIn" },
      {
        shop: [a("front"), a("back")],
        alpha: [a("one")],
        beta: [a("one"), a("two")],
        gamma: [a("two")],
      },
    ),
    missing: [],
  };
}

/**
 * App of apps: `root` deploys `argocd`, where its two child Applications live; each child deploys
 * its own namespace.
 */
export function argoAppOfApps(): ArchFixture {
  const a = (n: string) => `Application/argocd/${n}`;
  const nodes = [
    gnode(a("root")),
    gnode(a("child-a")),
    gnode(a("child-b")),
    gnode("AppProject/argocd/default"),
    gnode("Deployment/a/api"),
    gnode("Deployment/b/api"),
  ];
  return {
    nodes,
    edges: [
      gedge(a("root"), "manages", a("child-a")),
      gedge(a("root"), "manages", a("child-b")),
      gedge(a("root"), "project", "AppProject/argocd/default"),
      gedge(a("child-a"), "manages", "Deployment/a/api"),
      gedge(a("child-b"), "manages", "Deployment/b/api"),
    ],
    namespaces: records(
      nodes,
      { argocd: "builtIn" },
      { argocd: [a("root")], a: [a("child-a")], b: [a("child-b")] },
    ),
    missing: [],
  };
}

/** `n` Applications that all deploy `shop`, a Deployment each. */
export function argoMany(n: number): ArchFixture {
  const nodes: GraphNode[] = [];
  const edges: GraphEdge[] = [];
  const apps: string[] = [];
  for (let i = 0; i < n; i++) {
    const app = `Application/argocd/part-${i}`;
    apps.push(app);
    nodes.push(gnode(app), gnode(`Deployment/shop/part-${i}`));
    edges.push(gedge(app, "manages", `Deployment/shop/part-${i}`));
  }
  return {
    nodes,
    edges,
    namespaces: records(nodes, { argocd: "builtIn" }, { shop: apps }),
    missing: [],
  };
}

/** `denseBand(n)` deployed by one Application, which manages every Deployment and Service. */
export function argoDense(n: number): ArchFixture {
  const f = denseBand(n);
  const app = "Application/argocd/shop";
  const managed = f.nodes.filter(
    (x) => x.kind === "Deployment" || x.kind === "Service",
  );
  const nodes = [...f.nodes, gnode(app)];
  return {
    nodes,
    edges: [...f.edges, ...managed.map((x) => gedge(app, "manages", x.id))],
    namespaces: records(nodes, { argocd: "builtIn" }, { shop: [app] }),
    missing: [],
  };
}

/** `shop`'s record names an Application that is not drawn: no frame, the header's badge stays. */
export function argoGone(): ArchFixture {
  const nodes = [gnode("Deployment/shop/web")];
  return {
    nodes,
    edges: [],
    namespaces: records(nodes, {}, { shop: ["Application/argocd/gone"] }),
    missing: [],
  };
}

/** Every fixture of spec §11 and §13, and Grouped's own cases (phase 4 plan), by name. */
export const GROUPED_FIXTURES: [string, () => ArchFixture][] = [
  ["default", defaultCluster],
  ["big owner", () => bigOwner()],
  ["24 namespaces", () => manyNamespaces(24)],
  ["RBAC kinds missing", rbacMissing],
  ["two Applications", argoTwo],
  ["Applications in an application namespace", argoInApp],
  ["Application below", argoBelow],
  ["no load balancer", noLoadBalancer],
  ["bare Pods and a lonely Service", bareAndLonely],
  ["long names", longNames],
  ["only platform", onlyPlatform],
  ["config only", configOnly],
  ["dense namespace 12", () => denseBand(12)],
  ["dense namespace 24", () => denseBand(24)],
  ["dense platform namespace 12", () => denseBand(12, true)],
  ["dense platform namespace 24", () => denseBand(24, true)],
  ["dense cluster row 6", () => denseCluster(6)],
  ["dense cluster row 18", () => denseCluster(18)],
  ["across namespaces", crossNamespaces],
  ["Application on both shelves", argoMixed],
  ["shared destinations", argoShared],
  ["app of apps", argoAppOfApps],
  ["five Applications on one namespace", () => argoMany(5)],
  ["dense Argo CD namespace 12", () => argoDense(12)],
  ["dense Argo CD namespace 24", () => argoDense(24)],
  ["Application not drawn", argoGone],
  ["two platform namespaces fanning out", () => platformFan(6)],
];
