import { memo } from "react";
import type { GraphStatus } from "../../ipc/generated/GraphStatus";
import { KindIcon } from "./icons/KindIcon";
import { FIT, fitText, textW } from "./layout/text";
import styles from "./MapCanvas.module.css";
import { countText } from "./model";
import {
  type Box,
  CIRCLE_R,
  circleCentre,
  type ItemLook,
  type SceneChip,
  type SceneFrame,
  type SceneHeader,
  type SceneItem,
  type SceneLine,
  type SceneParts,
  type SceneRow,
  type SceneSquare,
  type SceneTile,
  type TileId,
} from "./scene";

/**
 * The parts of Architecture, Lanes and Grouped (map layouts spec §5.1, §6, §7, §8), drawn in
 * MapCanvas's SVG. Frames, headers and items carry their drawn key in `data-key`, which Grouped's
 * drags map to what they move; `data-id` marks a node, which a click selects.
 */

const classes = (...names: (string | false | undefined)[]) =>
  names.filter(Boolean).join(" ");

export const ArchFrame = memo(function ArchFrame({
  frame: f,
  apps,
  movable = false,
}: {
  frame: SceneFrame;
  /** An Argo CD frame's Applications, space-separated: its tab or chips, and the folded ones. */
  apps?: string;
  /** Whether a drag on it moves it (Grouped), so its whole area takes the pointer. */
  movable?: boolean;
}) {
  const b = f.box;
  const ids =
    f.kind === "strip"
      ? { "data-testid": "map-strip" }
      : f.kind === "platform"
        ? { "data-testid": "map-platform" }
        : f.kind === "card" || f.kind === "band" || f.kind === "namespace"
          ? {
              "data-testid": "map-namespace",
              "data-namespace": f.namespace,
              "data-role": f.role ?? undefined,
            }
          : f.kind === "section"
            ? {
                "data-testid": "map-section",
                "data-section": f.section ?? undefined,
                "data-namespace": f.namespace,
              }
            : f.kind === "lane"
              ? {
                  "data-testid": "map-lane",
                  "data-lane": f.section ?? undefined,
                }
              : f.kind === "argo"
                ? { "data-testid": "map-argo-frame", "data-apps": apps ?? "" }
                : {};
  const labelled =
    f.kind === "strip" || f.kind === "platform" || f.kind === "section";
  const section = f.kind === "section";
  return (
    <g
      className={classes(
        styles.archFrame,
        styles[`frame-${f.kind}`],
        movable && styles.movable,
      )}
      data-key={f.key}
      {...ids}
    >
      <rect x={b.x} y={b.y} width={b.w} height={b.h} />
      {labelled ? (
        <text
          x={b.x + 12}
          y={b.y + (section ? 15 : 18)}
          className={styles.frameLabel}
        >
          {f.label}
          {/* A section's note goes on a line of its own; the Platform frame's count follows its label. */}
          {f.sub && !section ? (
            <tspan dx={8} className={styles.frameSub}>
              {f.sub}
            </tspan>
          ) : null}
        </text>
      ) : null}
      {labelled && section && f.sub ? (
        <text x={b.x + 12} y={b.y + 29} className={styles.frameSub}>
          {f.sub}
        </text>
      ) : null}
    </g>
  );
});

export const ArchHeader = memo(function ArchHeader(props: {
  header: SceneHeader;
  dim: boolean;
  off?: boolean;
}) {
  const h = props.header;
  const b = h.box;
  if (h.look === "label") {
    // A platform namespace's label over its rows in a Lanes cell: the status dot and the name.
    return (
      <g
        className={classes(styles.archHeader, props.dim && styles.dim)}
        data-key={h.key}
        data-off-path={props.off ? "true" : undefined}
      >
        <title>{h.title}</title>
        <rect x={b.x} y={b.y} width={b.w} height={b.h} />
        <circle
          cx={b.x + 11}
          cy={b.y + b.h / 2}
          r={4}
          className={styles[`fill-${h.status}`]}
        />
        <text x={b.x + 22} y={b.y + b.h / 2 + 4} className={styles.archName}>
          {h.name}
        </text>
      </g>
    );
  }
  if (h.look === "tab") {
    // A Grouped namespace frame's corner tab: the dot, then the name, sub line and badge on one
    // line, as `partsBuilder.tabNeed` measured them; the menu button sits at its right end.
    return (
      <g
        className={classes(
          styles.archHeader,
          styles.tabHeader,
          props.dim && styles.dim,
        )}
        data-key={h.key}
        data-off-path={props.off ? "true" : undefined}
      >
        <title>{h.title}</title>
        <rect x={b.x} y={b.y} width={b.w} height={b.h} />
        <circle
          cx={b.x + 11}
          cy={b.y + b.h / 2}
          r={4}
          className={styles[`fill-${h.status}`]}
        />
        <text x={b.x + 22} y={b.y + b.h / 2 + 4.5} className={styles.archName}>
          {h.name}
          {h.sub ? (
            <tspan dx={8} className={styles.archSub}>
              {h.sub}
            </tspan>
          ) : null}
          {h.badge ? (
            <tspan dx={8} className={styles.archBadge}>
              {h.badge}
            </tspan>
          ) : null}
        </text>
      </g>
    );
  }
  return (
    <g
      className={classes(styles.archHeader, props.dim && styles.dim)}
      data-key={h.key}
      data-off-path={props.off ? "true" : undefined}
    >
      <title>{h.title}</title>
      <rect x={b.x} y={b.y} width={b.w} height={b.h} />
      <circle
        cx={b.x + 11}
        cy={b.y + 14}
        r={4}
        className={styles[`fill-${h.status}`]}
      />
      <text x={b.x + 22} y={b.y + 18} className={styles.archName}>
        {h.name}
      </text>
      <text x={b.x + 22} y={b.y + 33} className={styles.archSub}>
        {h.sub}
      </text>
      {h.badge ? (
        <text
          x={b.x + b.w - 8}
          y={b.y + 33}
          textAnchor="end"
          className={styles.archBadge}
        >
          {fitText(h.badge, b.w / 2, 11)}
        </text>
      ) : null}
    </g>
  );
});

const ICON: Readonly<Record<ItemLook, number>> = {
  tile: 18,
  chip: 14,
  box: 20,
  row: 14,
  pods: 20,
  circle: 24,
  tab: 16,
};
const TEXT_X: Readonly<Record<ItemLook, number>> = {
  tile: 30,
  chip: 26,
  box: 34,
  row: 26,
  pods: 34,
  circle: 0,
  tab: 28,
};

/** A Grouped circle's name lines: 12 px, the first this far below its box's top, then 15 apart. */
const CIRCLE_LINE_Y = 2 * CIRCLE_R + 15;
const CIRCLE_LINE_H = 15;

export const ArchItem = memo(function ArchItem(props: {
  item: SceneItem;
  status: GraphStatus | undefined;
  selected: boolean;
  dim: boolean;
  off?: boolean;
}) {
  const { item: it, status } = props;
  const b = it.box;
  const size = ICON[it.look];
  const headed = it.look === "box" || it.look === "pods" || it.look === "row";
  const iconY = headed ? (it.look === "row" ? 6 : 8) : (b.h - size) / 2;
  const nameY = headed || it.sub !== "" ? 17 : b.h / 2 + 4;
  const node = it.node;
  const nodeProps = node
    ? {
        "data-testid": "map-node",
        "data-id": node.id,
        "data-kind": node.kind,
        "data-status": status,
        "aria-selected": props.selected,
      }
    : {};
  const className = classes(
    styles.archItem,
    styles[`look-${it.look}`],
    props.selected && styles.selected,
    props.dim && styles.dim,
  );
  const kind = node ? node.kind : "Pod";
  if (it.look === "circle") {
    // Grouped's circle: the kind's icon in a ring, its name on up to three lines under it.
    const c = circleCentre(b);
    return (
      <g
        className={className}
        data-key={it.key}
        data-off-path={props.off ? "true" : undefined}
        {...nodeProps}
      >
        <title>{it.title}</title>
        <circle
          cx={c.x}
          cy={c.y}
          r={CIRCLE_R}
          className={status ? styles[status] : undefined}
        />
        <KindIcon
          kind={kind}
          size={size}
          x={c.x - size / 2}
          y={c.y - size / 2}
        />
        {(it.lines ?? [it.name]).map((line, i) => (
          <text
            // biome-ignore lint/suspicious/noArrayIndexKey: a circle's lines are its name cut in order; two may read the same.
            key={i}
            x={c.x}
            y={b.y + CIRCLE_LINE_Y + i * CIRCLE_LINE_H}
            textAnchor="middle"
            className={styles.archName}
          >
            {line}
          </text>
        ))}
      </g>
    );
  }
  return (
    <g
      className={className}
      data-key={it.key}
      data-off-path={props.off ? "true" : undefined}
      {...nodeProps}
    >
      <title>{it.title}</title>
      <rect
        x={b.x}
        y={b.y}
        width={b.w}
        height={b.h}
        className={status ? styles[status] : undefined}
      />
      <KindIcon kind={kind} size={size} x={b.x + 8} y={b.y + iconY} />
      {it.look === "tab" ? (
        // An Argo CD frame's tab: the name, then its health and sync on the same line.
        <text
          x={b.x + TEXT_X.tab}
          y={b.y + b.h / 2 + 4.5}
          className={styles.archName}
        >
          {it.name}
          {it.sub !== "" ? (
            <tspan dx={8} className={styles.archSub}>
              {it.sub}
            </tspan>
          ) : null}
        </text>
      ) : (
        <>
          <text
            x={b.x + TEXT_X[it.look]}
            y={b.y + nameY}
            className={styles.archName}
          >
            {it.name}
          </text>
          {it.sub !== "" ? (
            <text
              x={b.x + TEXT_X[it.look]}
              y={b.y + nameY + 14}
              className={styles.archSub}
            >
              {it.sub}
            </text>
          ) : null}
        </>
      )}
    </g>
  );
});

/** A row's inset before its name, and the gap before its status line. */
const ROW_TEXT_X = 8;
const ROW_SUB_GAP = 8;

/**
 * A row of a Grouped owner box (spec §8): an owned ReplicaSet or Job, its own node, over its Pod
 * squares. Its status line follows the name when both fit; the tooltip always has it.
 */
export const ArchRow = memo(function ArchRow(props: {
  row: SceneRow;
  kind: string;
  status: GraphStatus;
  selected: boolean;
  dim: boolean;
  off?: boolean;
}) {
  const r = props.row;
  const b = r.box;
  const fits =
    r.sub !== "" &&
    ROW_TEXT_X +
      (textW(r.name, 12) + textW(r.sub, 11)) / FIT +
      ROW_SUB_GAP +
      ROW_TEXT_X <=
      b.w;
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: spec E §8.4 marks the selected node; the drawing is hidden from assistive technology and the live region announces the selection.
    <g
      data-testid="map-node"
      data-id={r.id}
      data-kind={props.kind}
      data-status={props.status}
      aria-selected={props.selected}
      data-off-path={props.off ? "true" : undefined}
      className={classes(
        styles.ownerRow,
        props.selected && styles.selected,
        props.dim && styles.dim,
      )}
    >
      <title>{r.title}</title>
      <rect
        x={b.x}
        y={b.y}
        width={b.w}
        height={b.h}
        className={styles[props.status]}
      />
      <text x={b.x + ROW_TEXT_X} y={b.y + 14} className={styles.archName}>
        {r.name}
        {fits ? (
          <tspan dx={ROW_SUB_GAP} className={styles.archSub}>
            {r.sub}
          </tspan>
        ) : null}
      </text>
    </g>
  );
});

export const ArchSquare = memo(function ArchSquare(props: {
  square: SceneSquare;
  /** The node's kind: a Pod, or a StorageClass's PersistentVolume in Grouped. */
  kind: string;
  status: GraphStatus;
  selected: boolean;
  dim: boolean;
  off?: boolean;
}) {
  const s = props.square;
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: spec E §8.4 marks the selected node; the drawing is hidden from assistive technology and the live region announces the selection.
    <rect
      data-testid="map-node"
      data-id={s.id}
      data-kind={props.kind}
      data-status={props.status}
      aria-selected={props.selected}
      data-off-path={props.off ? "true" : undefined}
      x={s.box.x}
      y={s.box.y}
      width={s.box.w}
      height={s.box.h}
      className={classes(
        styles.square,
        styles[`fill-${props.status}`],
        props.selected && styles.selected,
        props.dim && styles.dim,
      )}
    >
      <title>{s.title}</title>
    </rect>
  );
});

/** A fold chip as drawn; its button lives in `ArchOverlay`. */
export function ArchChip({ chip: c }: { chip: SceneChip }) {
  const b = c.box;
  return (
    <g className={styles.foldChip}>
      <rect x={b.x} y={b.y} width={b.w} height={b.h} />
      <text x={b.x + b.w / 2} y={b.y + b.h - 3.5} textAnchor="middle">
        {c.open ? "Less" : `+${c.hidden}`}
      </text>
    </g>
  );
}

const TILE_ICON: Readonly<Record<TileId, string>> = {
  lb: "LoadBalancer",
  classes: "IngressClass",
  storage: "StorageClass",
  autoscaling: "HorizontalPodAutoscaler",
  policies: "NetworkPolicy",
  access: "ClusterRole",
};

export const ArchTile = memo(function ArchTile(props: {
  tile: SceneTile;
  status: GraphStatus | undefined;
  selected: string | null;
  dim(id: string): boolean;
  off(id: string): boolean;
}) {
  const t = props.tile;
  const b = t.box;
  const own =
    t.id === null
      ? {}
      : {
          "data-id": t.id,
          "data-kind": "LoadBalancer",
          "data-status": props.status,
          "aria-selected": props.selected === t.id,
        };
  return (
    <g
      data-testid="map-tile"
      data-tile={t.tile}
      className={classes(
        styles.archTile,
        t.id !== null && props.selected === t.id && styles.selected,
        t.id !== null && props.dim(t.id) && styles.dim,
      )}
      data-off-path={t.id !== null && props.off(t.id) ? "true" : undefined}
      {...own}
    >
      <rect x={b.x} y={b.y} width={b.w} height={b.h} />
      <KindIcon kind={TILE_ICON[t.tile]} size={20} x={b.x + 10} y={b.y + 10} />
      <text x={b.x + 38} y={b.y + 20} className={styles.archName}>
        {t.label}
      </text>
      <text x={b.x + 38} y={b.y + 35} className={styles.archSub}>
        {t.count}
      </text>
      {t.rows.map((r) => (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: spec E §8.4 marks the selected node; the drawing is hidden from assistive technology and the live region announces the selection.
        <g
          key={r.id}
          data-testid="map-tile-row"
          data-id={r.id}
          aria-selected={props.selected === r.id}
          data-off-path={props.off(r.id) ? "true" : undefined}
          className={classes(
            styles.tileRow,
            props.selected === r.id && styles.selected,
            props.dim(r.id) && styles.dim,
          )}
        >
          <title>{r.title}</title>
          <rect x={r.box.x} y={r.box.y} width={r.box.w} height={r.box.h} />
          <text x={r.box.x + 8} y={r.box.y + 12} className={styles.rowName}>
            {r.name}
          </text>
          <text x={r.box.x + 8} y={r.box.y + 24} className={styles.rowDetail}>
            {r.detail}
          </text>
        </g>
      ))}
      {t.more ? (
        <text
          x={t.more.box.x}
          y={t.more.box.y + 13}
          className={styles.tileMore}
        >
          {t.more.open ? "Less" : `+${t.more.hidden} more`}
        </text>
      ) : null}
    </g>
  );
});

export const ArchLine = memo(function ArchLine(props: {
  line: SceneLine;
  dim: boolean;
  /** Whether it is on the path while one shows; null while none does. */
  path: boolean | null;
  off?: boolean;
}) {
  const l = props.line;
  return (
    <g
      data-testid="map-line"
      data-line={l.kind === "servedBy" ? "served-by" : "argo"}
      data-from={l.from}
      data-to={l.to}
      data-path={props.path === null ? undefined : String(props.path)}
      data-off-path={props.off ? "true" : undefined}
      className={classes(
        styles.archLine,
        styles[`line-${l.kind}`],
        props.dim && styles.dim,
      )}
    >
      <path d={l.d} className={styles.line} />
      {l.head ? <path d={l.head} className={styles.head} /> : null}
      <path d={l.d} className={styles.hit}>
        <title>{l.title}</title>
      </path>
    </g>
  );
});

/**
 * The selection's halo (spec E §8.4) outside the selected line, whose 2.5 px ends 1.25 px out:
 * around a box, or a ring around a Grouped circle.
 */
export function ArchHalo(props: {
  box: Box;
  id: string;
  round?: boolean;
  dim: boolean;
  off?: boolean;
}) {
  const b = props.box;
  const out = 1.25 + 3;
  const c = circleCentre(b);
  return (
    <g
      data-testid="map-halo"
      data-for={props.id}
      data-off-path={props.off ? "true" : undefined}
      className={props.dim ? styles.dim : undefined}
    >
      {props.round ? (
        <circle cx={c.x} cy={c.y} r={CIRCLE_R + out} className={styles.halo} />
      ) : (
        <rect
          x={b.x - out}
          y={b.y - out}
          width={b.w + 2 * out}
          height={b.h + 2 * out}
          className={styles.halo}
        />
      )}
    </g>
  );
}

/** Each lane name's width: the column left of the bands, less its margins. */
const LANE_NAME_W = 18;

/**
 * Lanes' names (map layouts spec §7), upright in the column left of the bands. While the view
 * pans past that column, a name keeps to the view's left edge, inside its lane. `data-x` is where
 * it sits at rest, for the export.
 */
export function LaneNames(props: {
  frames: readonly SceneFrame[];
  view: { k: number; tx: number };
}) {
  // The scene x 4 screen px right of the view's left edge.
  const left = (4 - props.view.tx) / props.view.k;
  return (
    <g>
      {props.frames
        .filter((f) => f.kind === "lane")
        .map((f) => {
          const b = f.box;
          const rest = b.x + 4;
          const x = Math.max(rest, Math.min(left, b.x + b.w - LANE_NAME_W - 4));
          const cy = b.y + b.h / 2;
          return (
            <g
              key={f.key}
              className={styles.laneName}
              data-testid="map-lane-name"
              data-lane={f.section ?? undefined}
              data-x={rest}
              transform={`translate(${x} 0)`}
            >
              <rect x={0} y={b.y + 4} width={LANE_NAME_W} height={b.h - 8} />
              <text
                transform={`translate(${LANE_NAME_W / 2 + 4} ${cy}) rotate(-90)`}
                textAnchor="middle"
              >
                {f.label}
              </text>
            </g>
          );
        })}
    </g>
  );
}

/** Where `id` is drawn: its square, tile, tile row, owner row, item, or the item that draws it. */
export function archBox(parts: SceneParts, id: string): Box | null {
  const square = parts.squares.find((s) => s.id === id);
  if (square) return square.box;
  for (const t of parts.tiles) {
    if (t.id === id) return t.box;
    const row = t.rows.find((r) => r.id === id);
    if (row) return row.box;
  }
  // An owner row aliases to its box, but is drawn on its own.
  for (const i of parts.items) {
    const row = i.rows?.find((r) => r.id === id);
    if (row) return row.box;
  }
  const key = parts.alias[id] ?? id;
  return parts.items.find((i) => i.key === key)?.box ?? null;
}

/** Whether `id` is drawn as a Grouped circle, whose halo is a ring. */
export function archRound(parts: SceneParts, id: string): boolean {
  const key = parts.alias[id] ?? id;
  return parts.items.find((i) => i.key === key)?.look === "circle";
}

/** Each Argo CD frame's Applications by frame key: its tab or chips, then the folded ones. */
export function argoApps(parts: SceneParts): Map<string, string[]> {
  const out = new Map<string, string[]>();
  for (const f of parts.frames) if (f.kind === "argo") out.set(f.key, []);
  for (const i of parts.items) if (i.node) out.get(i.frame)?.push(i.key);
  for (const [id, key] of Object.entries(parts.alias)) out.get(key)?.push(id);
  return out;
}

/** What a fold chip hides: an Argo CD frame's Applications, else Pods. */
function foldNoun(chip: SceneChip): [string, string] {
  return chip.owner.startsWith("argo:")
    ? ["Application", "Applications"]
    : ["Pod", "Pods"];
}

/** A fold chip's accessible name: "Show 90 more Pods", "Show fewer Pods". */
export function foldLabel(chip: SceneChip): string {
  const [one, many] = foldNoun(chip);
  if (chip.open) return `Show fewer ${many}`;
  return `Show ${chip.hidden.toLocaleString("en-US")} more ${chip.hidden === 1 ? one : many}`;
}

/** A folded chip's tooltip: "90 Pods not drawn. Click to show them." */
export function foldTitle(chip: SceneChip): string {
  if (chip.open) return foldLabel(chip);
  const [one, many] = foldNoun(chip);
  return `${countText(chip.hidden, one, many)} not drawn. Click to show ${chip.hidden === 1 ? "it" : "them"}.`;
}

/**
 * The controls drawn in the scene that need an accessible name (fold chips and `+N more`), as
 * buttons over the SVG under the same transform.
 * The SVG stays the only thing exported.
 */
export function ArchOverlay(props: {
  chips: readonly SceneChip[];
  tiles: readonly SceneTile[];
  view: { k: number; tx: number; ty: number };
  onToggle(key: string): void;
}) {
  const place = (b: Box) => ({ left: b.x, top: b.y, width: b.w, height: b.h });
  return (
    <div className={styles.overlay}>
      <div
        className={styles.stage}
        style={{
          transform: `translate(${props.view.tx}px, ${props.view.ty}px) scale(${props.view.k})`,
        }}
      >
        {props.chips.map((c) => (
          <button
            key={`fold:${c.owner}`}
            type="button"
            className={styles.overlayButton}
            data-testid="map-pod-fold"
            data-owner={c.owner}
            data-count={c.hidden}
            aria-label={foldLabel(c)}
            title={foldTitle(c)}
            aria-expanded={c.open}
            style={place(c.box)}
            onClick={() => props.onToggle(c.owner)}
          />
        ))}
        {props.tiles.map((t) =>
          t.more ? (
            <button
              key={`more:${t.key}`}
              type="button"
              className={styles.overlayButton}
              data-testid="map-tile-more"
              data-tile={t.tile}
              aria-label={
                t.more.open ? "Show fewer" : `Show ${t.more.hidden} more`
              }
              aria-expanded={t.more.open}
              style={place(t.more.box)}
              onClick={() => props.onToggle(t.key)}
            />
          ) : null,
        )}
      </div>
    </div>
  );
}
