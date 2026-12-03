import { CIRCLE_R, type Pt, type SceneItem } from "../scene";
import type { Door, Grid, GroupedLayout, Place } from "./groupedLayout";
import type { Resolved } from "./partsEdges";
import type { Ports, Side } from "./route";

/**
 * Grouped's routes (decision D7): inside a namespace frame along the gaps between its columns and
 * the channel under its header; out of it through a door (the lane left of the application
 * column, or a Platform shelf slot's gap and the channel above its row); from the cluster row and
 * an Argo CD frame's tab row down their bottom ports. Every route is orthogonal and ends on a
 * circle's rim, a box's side or under a square.
 */

/** What a route end attaches to: an item, or a square under its owner. */
interface Anchor {
  key: string;
  item: SceneItem;
  place: Place;
  squareX?: number;
}

const back = (pts: Pt[]): Pt[] => [...pts].reverse();

export function groupedRouter(layout: GroupedLayout) {
  const items = new Map(layout.parts.items.map((i) => [i.key, i]));
  const anchor = (r: Resolved): Anchor | null => {
    const item = items.get(r.end.key);
    const place = layout.places[r.end.key];
    if (!item || !place) return null;
    return { key: r.end.key, item, place, squareX: r.end.squareX };
  };
  const circle = (a: Anchor) => a.item.look === "circle";
  /** The end as `Ports` sees it: a circle by its square, so ports spread around its centre. */
  const portEnd = (a: Anchor) => {
    const b = a.item.box;
    return circle(a)
      ? {
          key: a.key,
          box: {
            x: b.x + b.w / 2 - CIRCLE_R,
            y: b.y,
            w: 2 * CIRCLE_R,
            h: 2 * CIRCLE_R,
          },
          side: "R" as Side,
        }
      : { key: a.key, box: b, side: "R" as Side };
  };

  /** The points from the vertical channel at `g` into `a` on `side`. */
  function sideIn(
    a: Anchor,
    side: Side,
    g: number,
    ports: Ports,
    cls: string,
  ): Pt[] {
    const b = a.item.box;
    if (a.squareX !== undefined) {
      const bottom = b.y + b.h;
      return [
        [g, bottom + 3],
        [a.squareX, bottom + 3],
        [a.squareX, bottom],
      ];
    }
    const e = portEnd(a);
    const y = ports.y(e, side, cls);
    if (circle(a)) {
      const cx = b.x + b.w / 2;
      const dy = y - (b.y + CIRCLE_R);
      const dx = Math.sqrt(Math.max(0, CIRCLE_R * CIRCLE_R - dy * dy));
      return [
        [g, y],
        [side === "R" ? cx + dx : cx - dx, y],
      ];
    }
    return [
      [g, y],
      [side === "R" ? b.x + b.w : b.x, y],
    ];
  }

  /** The points from `a`'s bottom down to the horizontal channel at `y`. */
  function bottomOut(a: Anchor, y: number, ports: Ports, cls: string): Pt[] {
    const b = a.item.box;
    const x = a.squareX ?? ports.bottomX(portEnd(a), cls);
    // A circle's bottom is under its name: the route meets it at the bottom of its cell.
    const yb = b.y + b.h;
    return [
      [x, yb],
      [x, y],
    ];
  }

  const doorX = (d: Door) => (d.kind === "lane" ? layout.lane : d.x);

  /** From `a` in its frame out to the vertical line at `x`, as a route leaving `a`. */
  function cellOut(
    a: Anchor,
    grid: Grid,
    col: number,
    x: number,
    ports: Ports,
    cls: string,
  ): Pt[] {
    const start = back(sideIn(a, "L", grid.gaps[col], ports, cls));
    const last = start[start.length - 1];
    return col === 0
      ? [...start, [x, last[1]]]
      : [...start, [grid.gaps[col], grid.top], [x, grid.top]];
  }

  /** How a route leaves `a` for the area outside its frame or tab row: the points, and the door it reaches. */
  function leave(
    a: Anchor,
    ports: Ports,
    cls: string,
  ): { pts: Pt[]; door: Door | null } {
    const p = a.place;
    if (p.kind === "cluster")
      return { pts: bottomOut(a, layout.stripChannel, ports, cls), door: null };
    if (p.kind === "tab") {
      const area = layout.argos[p.argo];
      const x = doorX(area.door);
      const pts = bottomOut(a, area.strip, ports, cls);
      return { pts: [...pts, [x, area.strip]], door: area.door };
    }
    const grid = layout.grids[p.grid];
    return {
      pts: cellOut(a, grid, p.col, doorX(grid.door), ports, cls),
      door: grid.door,
    };
  }

  /** From the end of `leave` to the lane: up a slot's gap and along its shelf channel, or along the strip channel. */
  function toLane(door: Door | null): Pt[] {
    if (door === null) return [[layout.lane, layout.stripChannel]];
    if (door.kind === "lane") return [];
    return [
      [door.x, door.shelf],
      [layout.lane, door.shelf],
    ];
  }

  /** Between two ends outside each other's frames: out of `a`, through the doors, into `b`. */
  function across(a: Anchor, b: Anchor, ports: Ports, cls: string): Pt[] {
    const la = leave(a, ports, cls);
    const lb = leave(b, ports, cls);
    // Two cluster items meet along the strip channel; two slots of one shelf row along its channel.
    if (la.door === null && lb.door === null)
      return [...la.pts, ...back(lb.pts)];
    if (
      la.door?.kind === "slot" &&
      lb.door?.kind === "slot" &&
      la.door.row === lb.door.row
    ) {
      return [
        ...la.pts,
        [la.door.x, la.door.shelf],
        [lb.door.x, lb.door.shelf],
        ...back(lb.pts),
      ];
    }
    return [
      ...la.pts,
      ...toLane(la.door),
      ...back(toLane(lb.door)),
      ...back(lb.pts),
    ];
  }

  /** Both ends in one namespace frame: along the gaps between their columns and its top channel. */
  function inGrid(
    a: Anchor,
    b: Anchor,
    grid: Grid,
    ca: number,
    cb: number,
    ports: Ports,
    cls: string,
  ): Pt[] {
    const g = grid.gaps;
    if (ca < cb) {
      const out = back(sideIn(a, "R", g[ca + 1], ports, cls));
      const via: Pt[] =
        cb === ca + 1
          ? []
          : [
              [g[ca + 1], grid.top],
              [g[cb], grid.top],
            ];
      return [...out, ...via, ...sideIn(b, "L", g[cb], ports, cls)];
    }
    if (ca > cb) {
      const out = back(sideIn(a, "L", g[ca], ports, cls));
      const via: Pt[] =
        cb === ca - 1
          ? []
          : [
              [g[ca], grid.top],
              [g[cb + 1], grid.top],
            ];
      return [...out, ...via, ...sideIn(b, "R", g[cb + 1], ports, cls)];
    }
    return [
      ...back(sideIn(a, "R", g[ca + 1], ports, cls)),
      ...sideIn(b, "R", g[ca + 1], ports, cls),
    ];
  }

  /** From a tab or chip down into a namespace frame of its own Argo CD frame, along the margin. */
  function tabDown(
    t: Anchor,
    argo: string,
    b: Anchor,
    grid: Grid,
    cb: number,
    ports: Ports,
    cls: string,
  ): Pt[] {
    const area = layout.argos[argo];
    return [
      ...bottomOut(t, area.strip, ports, cls),
      [area.margin, area.strip],
      [area.margin, grid.top],
      [grid.gaps[cb], grid.top],
      ...sideIn(b, "L", grid.gaps[cb], ports, cls),
    ];
  }

  /** The route of an edge from `ra` to `rb`, or [] when either end is not placed. */
  return function route(
    ra: Resolved,
    rb: Resolved,
    ports: Ports,
    cls: string,
  ): Pt[] {
    const a = anchor(ra);
    const b = anchor(rb);
    if (!a || !b) return [];
    const pa = a.place;
    const pb = b.place;
    if (pa.kind === "cell" && pb.kind === "cell") {
      const ga = layout.grids[pa.grid];
      const gb = layout.grids[pb.grid];
      if (pa.grid === pb.grid)
        return inGrid(a, b, ga, pa.col, pb.col, ports, cls);
      // Two frames of one Argo CD frame meet along its margin.
      if (ga.argo !== "" && ga.argo === gb.argo) {
        const m = layout.argos[ga.argo].margin;
        return [
          ...cellOut(a, ga, pa.col, m, ports, cls),
          ...back(cellOut(b, gb, pb.col, m, ports, cls)),
        ];
      }
    }
    if (
      pa.kind === "tab" &&
      pb.kind === "cell" &&
      layout.grids[pb.grid].argo === pa.argo
    )
      return tabDown(a, pa.argo, b, layout.grids[pb.grid], pb.col, ports, cls);
    if (
      pb.kind === "tab" &&
      pa.kind === "cell" &&
      layout.grids[pa.grid].argo === pb.argo
    )
      return back(
        tabDown(b, pb.argo, a, layout.grids[pa.grid], pa.col, ports, cls),
      );
    if (pa.kind === "tab" && pb.kind === "tab" && pa.argo === pb.argo) {
      const y = layout.argos[pa.argo].strip;
      return [
        ...bottomOut(a, y, ports, cls),
        ...back(bottomOut(b, y, ports, cls)),
      ];
    }
    return across(a, b, ports, cls);
  };
}

/**
 * Whether an edge between the drawn keys `from` and `to` is drawn at rest (decision D6): every
 * one but an Application's `manages` into a namespace of its own frame, which its tab stands for.
 */
export function atRest(
  layout: GroupedLayout,
  rel: string,
  from: string,
  to: string,
): boolean {
  if (rel !== "manages") return true;
  const pa = layout.places[from];
  const pb = layout.places[to];
  if (pa?.kind !== "tab" || pb?.kind !== "cell") return true;
  return layout.grids[pb.grid].argo !== pa.argo;
}
