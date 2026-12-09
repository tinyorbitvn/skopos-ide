import * as RD from "@radix-ui/react-dialog";
import type { ReactNode } from "react";
import styles from "./Dialog.module.css";

export function Dialog(props: {
  open: boolean;
  onOpenChange(o: boolean): void;
  title: string;
  children: ReactNode;
  footer?: ReactNode;
  testId?: string;
  /** 760 px instead of 440 px, for a dialog with a table or a stepper (the cloud wizard). */
  wide?: boolean;
  /** Radix's Escape handler; `event.preventDefault()` keeps the dialog open. */
  onEscapeKeyDown?(event: KeyboardEvent): void;
}) {
  return (
    <RD.Root open={props.open} onOpenChange={props.onOpenChange}>
      <RD.Portal>
        <RD.Overlay className={styles.overlay} />
        <RD.Content
          className={
            props.wide ? `${styles.content} ${styles.wide}` : styles.content
          }
          aria-describedby={undefined}
          data-testid={props.testId}
          onEscapeKeyDown={props.onEscapeKeyDown}
        >
          <RD.Title className={styles.title}>{props.title}</RD.Title>
          <div className={styles.body}>{props.children}</div>
          {props.footer ? (
            <div className={styles.footer}>{props.footer}</div>
          ) : null}
        </RD.Content>
      </RD.Portal>
    </RD.Root>
  );
}
