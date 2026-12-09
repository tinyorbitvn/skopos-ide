import { Check } from "./icons";
import styles from "./Stepper.module.css";

/**
 * The steps of a flow, in order (cloud wizard spec §8.2). A step before `current` is done and
 * is a button that goes back to it. The current one has `aria-current="step"` and shows as
 * failed when `failed` is set. Later steps cannot be clicked. Step n's test id is
 * `<testId>-<n>`, counting from 1.
 */
export function Stepper(props: {
  label: string;
  steps: string[];
  /** The current step, counting from 0. */
  current: number;
  failed?: boolean;
  onSelect(index: number): void;
  testId?: string;
}) {
  return (
    <ol className={styles.stepper} aria-label={props.label}>
      {props.steps.map((label, index) => {
        const state =
          index < props.current
            ? "done"
            : index > props.current
              ? "upcoming"
              : props.failed
                ? "failed"
                : "current";
        const testId = props.testId
          ? `${props.testId}-${index + 1}`
          : undefined;
        const marker = (
          <span className={styles.marker} aria-hidden="true">
            {state === "done" ? (
              <Check size={12} />
            ) : state === "failed" ? (
              "!"
            ) : (
              index + 1
            )}
          </span>
        );
        return (
          <li
            key={label}
            className={`${styles.step} ${styles[state]}`}
            data-state={state}
          >
            {state === "done" ? (
              <button
                type="button"
                className={styles.back}
                data-testid={testId}
                onClick={() => props.onSelect(index)}
              >
                {marker}
                {label}
              </button>
            ) : (
              <span
                className={styles.label}
                data-testid={testId}
                aria-current={index === props.current ? "step" : undefined}
              >
                {marker}
                {label}
              </span>
            )}
          </li>
        );
      })}
    </ol>
  );
}
