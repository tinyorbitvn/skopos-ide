import { USAGE_CRITICAL_AT, USAGE_WARN_AT } from "../design/UsageDonut";
import styles from "./usageColumns.module.css";

/** A bar's level, at the thresholds the usage donut uses. */
export function usageLevel(percent: number): "ok" | "warn" | "critical" {
  if (percent >= USAGE_CRITICAL_AT) return "critical";
  if (percent >= USAGE_WARN_AT) return "warn";
  return "ok";
}

/**
 * A share drawn as a bar, then its percent; `title` says the amounts on hover. `levels`
 * colours the bar ok, warn or critical; `neutral` keeps one quiet colour, for a share of a
 * request, which a Pod may pass. The bar stops at full; the percent does not.
 */
export function ShareBar(props: {
  percent: number;
  label: string;
  title: string;
  tone?: "levels" | "neutral";
  testId?: string;
  /** Text after the percent, such as a GPU count. */
  suffix?: string;
}) {
  const shown = Math.min(100, Math.max(0, props.percent));
  return (
    <span
      className={styles.share}
      data-testid={props.testId}
      title={props.title}
    >
      {/* biome-ignore lint/a11y/useSemanticElements: WebKit draws <meter> its own way; this bar uses the design tokens. */}
      <span
        role="meter"
        aria-label={props.label}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={shown}
        className={styles.track}
        data-level={
          props.tone === "neutral" ? "neutral" : usageLevel(props.percent)
        }
      >
        <span className={styles.fill} style={{ width: `${shown}%` }} />
      </span>
      <span
        className={styles.percent}
      >{`${props.percent}%${props.suffix ?? ""}`}</span>
    </span>
  );
}
