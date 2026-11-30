import { SVG_ART, type SvgArt } from "../../../design/icons";
import { ARGO_ICONS } from "./argoIcons";
import styles from "./KindIcon.module.css";
import { type IconPath, K8S_ICONS, type K8sIconName } from "./k8sIcons";

/** The Kubernetes Icons Set file of each kind that has one (spec E §14.1, spec §3.3). */
const FILE: Readonly<Record<string, K8sIconName>> = {
  Pod: "pod",
  Deployment: "deploy",
  ReplicaSet: "rs",
  StatefulSet: "sts",
  DaemonSet: "ds",
  Job: "job",
  CronJob: "cronjob",
  Service: "svc",
  Ingress: "ing",
  ConfigMap: "cm",
  Secret: "secret",
  ServiceAccount: "sa",
  PersistentVolumeClaim: "pvc",
  Namespace: "ns",
  Role: "role",
  RoleBinding: "rb",
  ClusterRole: "c-role",
  ClusterRoleBinding: "crb",
  NetworkPolicy: "netpol",
  CiliumNetworkPolicy: "netpol",
  CiliumClusterwideNetworkPolicy: "netpol",
  StorageClass: "sc",
  PersistentVolume: "pv",
  HorizontalPodAutoscaler: "hpa",
};

/** Kinds the set has no icon for: the set's frame with a white Lucide glyph. */
const FRAMED: Readonly<Record<string, SvgArt>> = {
  Gateway: SVG_ART.DoorOpen,
  HTTPRoute: SVG_ART.Route,
  GatewayClass: SVG_ART.Layers,
  IngressClass: SVG_ART.Signpost,
  ApplicationSet: SVG_ART.Boxes,
  AppProject: SVG_ART.FolderKanban,
};

/** The icon of an Argo CD Application: the Argo logo (spec §3.3). */
const ARGO = "argo";

/**
 * The name of the icon a kind gets: its file, the Argo logo, a framed glyph, the load
 * balancer badge or `crd`.
 */
export function iconName(kind: string): string {
  if (FILE[kind]) return FILE[kind];
  if (kind === "Application") return ARGO;
  if (FRAMED[kind]) return kind;
  if (kind === "LoadBalancer") return kind;
  return "crd";
}

const toProp = (key: string) =>
  key.replace(/-([a-z])/g, (_, c: string) => c.toUpperCase());

function Path({ path }: { path: IconPath }) {
  const paint: Record<string, string> = {};
  for (const item of path.s.split(";")) {
    const at = item.indexOf(":");
    if (at > 0) paint[toProp(item.slice(0, at))] = item.slice(at + 1);
  }
  return <path d={path.d} transform={path.t || undefined} {...paint} />;
}

/** A circle around the frame's centre, for the load balancer badge. */
const circle = (r: number) =>
  `M${9.017 - r} 8.75a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`;

const BADGE: IconPath[] = [
  { d: circle(8.4), s: "fill:#ffffff", t: "" },
  { d: circle(7.75), s: "fill:#5b6672", t: "" },
];

/** The glyph's box inside the frame, in the frame's units. */
const GLYPH_X = 4.697;
const GLYPH_Y = 4.43;
const GLYPH_SIZE = 8.64;

function Glyph({ icon: Icon, turn }: { icon: SvgArt; turn?: number }) {
  const cx = GLYPH_X + GLYPH_SIZE / 2;
  const cy = GLYPH_Y + GLYPH_SIZE / 2;
  return (
    <g transform={turn ? `rotate(${turn} ${cx} ${cy})` : undefined}>
      <Icon
        x={GLYPH_X}
        y={GLYPH_Y}
        width={GLYPH_SIZE}
        height={GLYPH_SIZE}
        color="#ffffff"
        strokeWidth={1.7}
      />
    </g>
  );
}

export interface KindIconProps {
  kind: string;
  size: number;
  /** Where the icon's top-left corner sits inside an enclosing SVG. */
  x?: number;
  y?: number;
}

/**
 * A kind's icon at `size` pixels, hidden from assistive technology (spec E §14.1). An
 * Application draws both files of the Argo logo: the stylesheet shows the black one in the
 * light theme and the white one in the dark theme, and an export keeps that choice, as it
 * inlines each element's computed `display`.
 */
export function KindIcon({ kind, size, x, y }: KindIconProps) {
  const name = iconName(kind);
  const file: K8sIconName | undefined = FILE[kind];
  const framed: SvgArt | undefined = FRAMED[kind];
  const packed = file
    ? K8S_ICONS[file]
    : name === "crd"
      ? K8S_ICONS.crd
      : name === ARGO
        ? ARGO_ICONS.black
        : K8S_ICONS.ing;
  return (
    <svg
      x={x}
      y={y}
      width={size}
      height={size}
      viewBox={packed.vb}
      aria-hidden="true"
      focusable="false"
      data-icon={name}
    >
      {file || name === "crd"
        ? packed.paths.map((p) => <Path key={`${p.t}${p.d}`} path={p} />)
        : null}
      {name === ARGO ? (
        <>
          <g className={styles.logoLight} data-variant="light">
            {ARGO_ICONS.black.paths.map((p) => (
              <Path key={`${p.t}${p.d}`} path={p} />
            ))}
          </g>
          <g className={styles.logoDark} data-variant="dark">
            {ARGO_ICONS.white.paths.map((p) => (
              <Path key={`${p.t}${p.d}`} path={p} />
            ))}
          </g>
        </>
      ) : null}
      {framed ? (
        <>
          {K8S_ICONS.ing.paths.slice(0, 2).map((p) => (
            <Path key={`${p.t}${p.d}`} path={p} />
          ))}
          <Glyph icon={framed} />
        </>
      ) : null}
      {name === "LoadBalancer" ? (
        <>
          {BADGE.map((p) => (
            <Path key={`${p.t}${p.d}`} path={p} />
          ))}
          <Glyph icon={SVG_ART.Split} turn={90} />
        </>
      ) : null}
    </svg>
  );
}
