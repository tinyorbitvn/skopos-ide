import type { ReactNode } from "react";
import { Button } from "../../design/Button";
import { IconButton } from "../../design/IconButton";
import { X } from "../../design/icons";
import { Spinner } from "../../design/Spinner";
import type { Depth } from "./layout/neighborhood";
import styles from "./MapStates.module.css";
import { countText, MAX_NODES, type NamespaceShare } from "./model";

/** Waiting for the first snapshot (spec E §17). */
export function MapLoading() {
  return (
    <div className={styles.block} data-testid="map-loading">
      <Spinner label="Reading resources…" />
    </div>
  );
}

/** A `failure` event, or a subscribe call that failed. */
export function MapError({
  message,
  onRetry,
}: {
  message: string;
  onRetry(): void;
}) {
  return (
    <div className={styles.block} role="alert" data-testid="map-error">
      <p className={styles.text}>{`The map could not be built: ${message}`}</p>
      <Button data-testid="map-retry" onClick={onRetry}>
        Retry
      </Button>
    </div>
  );
}

/** Nothing to draw, with an optional action. */
export function MapEmpty({
  text,
  children,
}: {
  text: string;
  children?: ReactNode;
}) {
  return (
    <div className={styles.block} data-testid="map-empty">
      <p className={styles.text}>{text}</p>
      {children}
    </div>
  );
}

/** A note above the canvas. */
export function MapNote({
  text,
  testId = "map-note",
}: {
  text: string;
  testId?: string;
}) {
  return (
    <p className={styles.note} role="note" data-testid={testId}>
      {text}
    </p>
  );
}

/** A note above the canvas that stays until the person dismisses it. */
export function MapLimitNote({
  text,
  onDismiss,
}: {
  text: string;
  onDismiss(): void;
}) {
  return (
    <div className={styles.limit} role="note" data-testid="map-limit-note">
      <p className={styles.limitText}>{text}</p>
      <IconButton
        label="Dismiss"
        icon={<X size={14} aria-hidden="true" />}
        data-testid="map-limit-dismiss"
        onClick={onDismiss}
      />
    </div>
  );
}

/** In place of the canvas when more than `MAX_NODES` would be drawn, with ways to draw fewer. */
export function MapTooMany({
  text,
  children,
}: {
  text: string;
  children?: ReactNode;
}) {
  return (
    <div className={styles.block} data-testid="map-too-many">
      <h2 className={styles.heading}>Too many resources to draw</h2>
      <p className={styles.text}>{text}</p>
      {children}
    </div>
  );
}

export const NO_NODES = "No resources in the selected namespaces.";
export const ALL_HIDDEN =
  "All namespaces are hidden. Pick one above to draw the map.";
export const ALL_KINDS_HIDDEN =
  "All kinds are hidden. Pick one in Kinds to draw the map.";

/** What is left to do when one namespace is shown and still over the cap. */
export const KINDS_HINT = "Hide some kinds in the kind filter to draw the map.";

/**
 * The cluster map's ways to draw fewer: its largest namespaces, each with Hide when another
 * namespace stays shown, and a button that hides the kinds with the most objects.
 */
export function TooManyChoices({
  shares,
  onHideNamespace,
  kinds,
}: {
  shares: readonly NamespaceShare[];
  onHideNamespace: ((namespace: string) => void) | null;
  kinds: { label: string; onHide(): void } | null;
}) {
  return (
    <>
      {shares.length > 0 ? (
        <ul
          className={styles.shares}
          aria-label="Namespaces with the most resources"
          data-testid="map-too-many-namespaces"
        >
          {shares.map((s) => (
            <li key={s.namespace} className={styles.share}>
              <span className={styles.shareName}>{s.namespace}</span>
              <span className={styles.shareCount}>
                {countText(s.count, "resource", "resources")}
              </span>
              {onHideNamespace ? (
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label={`Hide ${s.namespace}`}
                  data-testid={`map-too-many-hide-${s.namespace}`}
                  onClick={() => onHideNamespace(s.namespace)}
                >
                  Hide
                </Button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
      {kinds ? (
        <Button
          size="sm"
          data-testid="map-too-many-kinds"
          onClick={kinds.onHide}
        >
          {kinds.label}
        </Button>
      ) : null}
      {onHideNamespace === null ? (
        <p className={styles.text} data-testid="map-too-many-hint">
          {KINDS_HINT}
        </p>
      ) : null}
    </>
  );
}

const CAP = MAX_NODES.toLocaleString("en-US");

/** The cluster map's cap, which counts the drawn nodes after the Kinds filter. */
export function tooManyDrawnText(n: number): string {
  return `${countText(n, "resource", "resources")} in the selected namespaces and kinds. The map draws up to ${CAP} at once.`;
}

/** "1,742 resources within 2 hops of this Deployment. The map draws up to 1,500 at once." */
export function tooManyFocusText(
  n: number,
  depth: Depth,
  kind: string,
): string {
  const reach =
    depth === "all"
      ? `connected to this ${kind}`
      : `within ${countText(depth, "hop", "hops")} of this ${kind}`;
  return `${countText(n, "resource", "resources")} ${reach}. The map draws up to ${CAP} at once.`;
}

/**
 * The note while a cluster with more than `MAX_NODES` resources has namespaces hidden:
 * "4,210 resources in this cluster, more than the map draws at once (1,500), so 1 of 12
 * namespaces is shown. Pick more in the namespace filter."
 */
export function limitNoteText(
  total: number,
  shown: number,
  all: number,
): string {
  return `${countText(total, "resource", "resources")} in this cluster, more than the map draws at once (${CAP}), so ${shown.toLocaleString("en-US")} of ${countText(all, "namespace", "namespaces")} ${shown === 1 ? "is" : "are"} shown. Pick more in the namespace filter.`;
}

/** "No resource matches “web”." */
export function noMatchText(search: string): string {
  return `No resource matches “${search.trim()}”.`;
}

/** "Deployment web no longer exists." */
export function goneText(kind: string, name: string): string {
  return `${kind} ${name} no longer exists.`;
}
