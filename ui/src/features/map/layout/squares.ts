import type { GraphStatus } from "../../../ipc/generated/GraphStatus";
import { linksOf, type MapModel, nodeOf, statusLine } from "../model";
import type { SceneChip, SceneSquare } from "../scene";

/** A Pod of an owner's strip, and whether it never folds (map layouts spec §5.2). */
export interface StripPod {
  id: string;
  name: string;
  status: GraphStatus;
  title: string;
  pinned: boolean;
}

export interface SquareSize {
  size: number;
  gap: number;
  rows: number;
}

/** Squares in a card's owner box, and in a platform namespace's row. */
export const CARD_SQUARES: SquareSize = { size: 10, gap: 4, rows: 2 };
export const ROW_SQUARES: SquareSize = { size: 8, gap: 3, rows: 1 };

const RANK: Readonly<Record<GraphStatus, number>> = {
  critical: 0,
  warning: 1,
  nominal: 2,
  neutral: 3,
};

/** Unhealthy first, then natural name order. */
export function byHealth(a: StripPod, b: StripPod): number {
  return (
    RANK[a.status] - RANK[b.status] ||
    a.name.localeCompare(b.name, "en", { numeric: true }) ||
    a.id.localeCompare(b.id)
  );
}

/**
 * The Pods of one strip, each marked pinned when it has an edge that not every Pod of the strip
 * has, a `warning` or `critical` status, or is in `keep` (the selection and the search's matches).
 */
export function stripPods(
  model: MapModel,
  pods: readonly string[],
  keep: ReadonlySet<string>,
): StripPod[] {
  const signs = pods.map(
    (id) =>
      new Set(
        linksOf(model, id)
          .filter((l) => l.rel !== "owns")
          .map((l) => `${l.out ? ">" : "<"}${l.rel}|${l.other}`),
      ),
  );
  const common = new Set(
    signs.length === 0
      ? []
      : [...signs[0]].filter((s) => signs.every((t) => t.has(s))),
  );
  return pods.map((id, i) => {
    const node = nodeOf(model, id);
    const own = [...signs[i]].some((s) => !common.has(s));
    return {
      id,
      name: node.name,
      status: node.status,
      title: `${node.kind} ${node.name}, ${statusLine(node)}`,
      pinned:
        own ||
        node.status === "warning" ||
        node.status === "critical" ||
        keep.has(id),
    };
  });
}

/**
 * An owner's Pods as squares from (x, y) in width `w` (map layouts spec §5.1, §5.2): pinned Pods
 * first, then the rest up to `size.rows` rows; what is left folds into a chip of two square slots,
 * three when its count reaches 100. A chip never breaks across rows.
 */
export function podStrip(
  owner: string,
  pods: readonly StripPod[],
  x: number,
  y: number,
  w: number,
  open: boolean,
  size: SquareSize,
): { squares: SceneSquare[]; chip: SceneChip | null; height: number } {
  const step = size.size + size.gap;
  const per = Math.max(3, Math.floor((w + size.gap) / step));
  const cap = per * size.rows;
  const pinned = pods.filter((p) => p.pinned).sort(byHealth);
  const rest = pods.filter((p) => !p.pinned).sort(byHealth);
  const over = pinned.length + rest.length > cap && rest.length > 0;
  const need =
    over && rest.length - Math.max(0, cap - pinned.length - 3) >= 100 ? 3 : 2;
  const folded = over ? Math.max(0, cap - pinned.length - need) : rest.length;
  const shown = [...pinned, ...(open ? rest : rest.slice(0, folded))];
  const at = (i: number) => ({
    x: x + (i % per) * step,
    y: y + Math.floor(i / per) * step,
  });
  const squares = shown.map(
    (p, i): SceneSquare => ({
      id: p.id,
      owner,
      box: { ...at(i), w: size.size, h: size.size },
      status: p.status,
      title: p.title,
    }),
  );
  let slots = shown.length;
  let chip: SceneChip | null = null;
  if (over) {
    if (slots % per > per - need) slots += per - (slots % per);
    const p = at(slots);
    chip = {
      owner,
      box: { x: p.x, y: p.y - 2, w: need * step - size.gap, h: size.size + 4 },
      hidden: rest.length - folded,
      open,
    };
    slots += need;
  }
  return {
    squares,
    chip,
    height: Math.max(1, Math.ceil(slots / per)) * step - size.gap,
  };
}
