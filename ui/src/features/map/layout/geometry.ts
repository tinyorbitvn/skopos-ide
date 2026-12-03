import { FOCUS_SIZE, NODE_SIZE } from "./constants";

/** `h` runs the flow left to right; `v` runs it top to bottom for narrow panels. */
export type Flow = "h" | "v";

export interface Point {
  x: number;
  y: number;
}

/** Node centres, and for boxes their top-left corner, by node id or box key. */
export type Positions = Record<string, Point>;

/** A box or a node's rectangle; `lab` is the room its name takes below it. */
export interface Rect {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
  lab: number;
  cx: number;
  cy: number;
}

/** Half the width a node's name takes under its icon, from 36 to 110. */
export function labelHalf(name: string): number {
  return Math.max(36, Math.min(200, name.length * 6.6) / 2 + 10);
}

/** The icon size of a node. */
export function leafSize(focus: boolean): number {
  return focus ? FOCUS_SIZE : NODE_SIZE;
}

/** The width of a node's cell: its icon with room around it, or its name. */
export function cellW(name: string, focus: boolean): number {
  return Math.max(leafSize(focus) + 16, 2 * labelHalf(name));
}
