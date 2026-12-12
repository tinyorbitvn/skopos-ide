export type ExternalUrl =
  | { ok: true; url: string }
  | { ok: false; message: string };

/**
 * Whether `open_external` may open a URL, by the desktop's rule (`external_url.rs`):
 * `https`, or `http` to `localhost` or `127.0.0.1`, and never with a user name or password.
 * A refusal quotes nothing from the URL.
 */
export function externalUrl(raw: unknown): ExternalUrl {
  if (typeof raw !== "string") {
    return { ok: false, message: "the URL cannot be read" };
  }
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return { ok: false, message: "the URL cannot be read" };
  }
  if (url.username !== "" || url.password !== "") {
    return {
      ok: false,
      message: "a URL with a user name or password cannot be opened",
    };
  }
  const local = url.hostname === "localhost" || url.hostname === "127.0.0.1";
  if (url.protocol === "https:" || (url.protocol === "http:" && local)) {
    return { ok: true, url: url.href };
  }
  return {
    ok: false,
    message: "only https, or http to this computer, can be opened",
  };
}
