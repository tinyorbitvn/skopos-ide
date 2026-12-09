import { Button, CopyButton, toast } from "../../design";
import { ExternalLink } from "../../design/icons";
import { api } from "../../ipc/api";
import { failureMessage } from "../../ipc/client";
import type { SignInPrompt } from "../../ipc/generated/SignInPrompt";
import styles from "./SignInPromptCard.module.css";

/**
 * What a cluster's credential plugin printed while it waits for the person to sign in, such
 * as `kubelogin`'s device code: its page opens in the browser and its code copies.
 */
export function SignInPromptCard(props: {
  prompt: SignInPrompt;
  /** Above the lines; the credential plugin's wording unless given. */
  hint?: string;
}) {
  const { url, code, lines } = props.prompt;
  return (
    <div className={styles.card} data-testid="cluster-sign-in-prompt">
      <h3 className={styles.heading}>Waiting for sign-in</h3>
      <p className={styles.hint}>
        {props.hint ??
          "The credential plugin waits until you sign in. Its instructions:"}
      </p>
      <pre className={styles.lines}>{lines.join("\n")}</pre>
      {url !== null || code !== null ? (
        <div className={styles.actions}>
          {url !== null ? (
            <Button
              variant="primary"
              data-testid="cluster-sign-in-open"
              onClick={() => {
                api
                  .openExternal(url)
                  .catch((error) =>
                    toast.error(
                      "Could not open the sign-in page",
                      failureMessage(error),
                    ),
                  );
              }}
            >
              <ExternalLink size={14} aria-hidden="true" />
              Open sign-in page
            </Button>
          ) : null}
          {code !== null ? (
            <span className={styles.code}>
              <span className={styles.codeLabel}>Code</span>
              <code data-testid="cluster-sign-in-code">{code}</code>
              <CopyButton
                value={() => code}
                what="code"
                testId="cluster-sign-in-copy"
              />
            </span>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
