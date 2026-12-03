/**
 * Manrope advance widths in thousandths of an em (letter spacing −0.011 em included), measured in
 * Chrome for printable ASCII and · … – →, at weight 500 (labels) and 600 (names). Layouts size text
 * with them and decide on `FIT` of the room, so text a little wider than the estimate costs blank
 * space, never an overlap (map layouts spec §5.6).
 */
const CHARS =
  " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~·…–→";
const W500 = [
  189, 318, 406, 913, 604, 890, 646, 227, 424, 424, 435, 564, 267, 409, 259,
  266, 609, 609, 609, 609, 609, 609, 609, 609, 609, 609, 302, 307, 611, 739,
  611, 522, 896, 666, 608, 712, 670, 564, 499, 703, 686, 238, 465, 600, 507,
  834, 684, 721, 604, 721, 630, 632, 643, 697, 605, 938, 612, 591, 620, 402,
  392, 402, 662, 649, 495, 552, 589, 536, 590, 580, 352, 589, 594, 238, 252,
  499, 238, 854, 594, 590, 589, 590, 362, 520, 400, 594, 512, 768, 525, 527,
  520, 418, 258, 418, 669, 229, 647, 529, 989,
];
const W600 = [
  189, 334, 431, 916, 618, 890, 652, 242, 433, 433, 444, 562, 280, 409, 276,
  280, 609, 609, 609, 609, 609, 609, 609, 609, 609, 609, 317, 320, 618, 739,
  618, 532, 900, 678, 614, 720, 680, 569, 505, 712, 698, 254, 478, 618, 514,
  840, 696, 730, 616, 730, 640, 646, 646, 703, 618, 952, 628, 610, 636, 407,
  406, 407, 666, 649, 511, 558, 597, 544, 598, 586, 360, 597, 604, 254, 264,
  513, 254, 871, 604, 598, 597, 598, 376, 525, 412, 604, 527, 780, 534, 538,
  522, 428, 274, 428, 687, 242, 673, 529, 989,
];
/** A character outside the tables, in thousandths of an em. */
const OTHER = 620;

/** The share of the room a layout lets text take. */
export const FIT = 0.97;

/** The width of `text` at `px` pixels, weight 600 when `bold`, else 500. */
export function textW(text: string, px: number, bold = false): number {
  const table = bold ? W600 : W500;
  let sum = 0;
  for (const ch of text) {
    const i = CHARS.indexOf(ch === " " ? " " : ch);
    sum += i < 0 ? OTHER : table[i];
  }
  return (sum / 1000) * px;
}

/** `text` when it fits `room`, else its longest start that fits with `…` after it. */
export function fitText(
  text: string,
  room: number,
  px: number,
  bold = false,
): string {
  const max = room * FIT;
  if (textW(text, px, bold) <= max) return text;
  const ellipsis = textW("…", px, bold);
  let out = "";
  let width = 0;
  for (const ch of text) {
    const w = textW(ch, px, bold);
    if (width + w + ellipsis > max) break;
    out += ch;
    width += w;
  }
  return `${out.trimEnd()}…`;
}

/**
 * `text` on lines that fit `room`, broken after a space, a hyphen or a dot; a part wider than a
 * line breaks between characters. Past `max` lines the last one ends in `…`. Ported from the
 * board's `mcLines`, which counts the lines a Grouped circle's name takes.
 */
export function wrapText(
  text: string,
  room: number,
  px: number,
  bold: boolean,
  max: number,
): string[] {
  const limit = room * FIT;
  const width = (s: string) => textW(s.trimEnd(), px, bold);
  const raw: string[] = [];
  let cur = "";
  for (const part of text.split(/(?<=[ .-])/)) {
    if (cur !== "" && width(cur + part) > limit) {
      raw.push(cur);
      cur = "";
    }
    if (width(part) <= limit) {
      cur += part;
      continue;
    }
    for (const ch of part) {
      if (cur !== "" && width(cur + ch) > limit) {
        raw.push(cur);
        cur = "";
      }
      cur += ch;
    }
  }
  if (cur !== "") raw.push(cur);
  if (raw.length <= max) return raw.map((l) => l.trimEnd());
  const last = fitText(raw.slice(max - 1).join(""), room, px, bold);
  return [...raw.slice(0, max - 1).map((l) => l.trimEnd()), last];
}
