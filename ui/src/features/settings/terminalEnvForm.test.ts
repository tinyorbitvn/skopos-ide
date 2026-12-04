import { describe, expect, it } from "vitest";
import { type EnvRow, envErrors, secretValuesToSave } from "./terminalEnvForm";

const row = (
  key: string,
  name: string,
  value = "",
  secret = false,
): EnvRow => ({
  key,
  name,
  value,
  secret,
});

describe("terminal variable checks", () => {
  it("checks names like core does", () => {
    const errors = envErrors(
      [
        row("a", "1X"),
        row("b", "Path"),
        row("c", "KUBECONFIG"),
        row("d", "skopos_x"),
        row("e", "ok"),
        row("f", "OK"),
      ],
      {},
      [],
    );
    expect(errors.a?.name).toBe(
      "Use letters, digits and _, not starting with a digit",
    );
    expect(errors.b?.name).toBe("PATH is set by the app");
    expect(errors.c?.name).toBe("KUBECONFIG is set by the app");
    expect(errors.d?.name).toBe("SKOPOS_ names are reserved");
    expect(errors.e).toBeUndefined();
    expect(errors.f?.name).toBe("Another variable has this name");
  });

  it("asks for a value for a new secret, and limits its size", () => {
    expect(envErrors([row("a", "TOKEN", "", true)], {}, [])["a"]?.value).toBe(
      "Enter a value",
    );
    expect(
      envErrors([row("a", "TOKEN", "", true)], {}, ["TOKEN"])["a"],
    ).toBeUndefined();
    // A case-only rename keeps the saved value (one keychain entry per name in any case).
    expect(
      envErrors([row("a", "token", "", true)], {}, ["TOKEN"])["a"],
    ).toBeUndefined();
    expect(
      envErrors([row("a", "TOKEN", "", true)], { a: "é".repeat(513) }, [])["a"]
        ?.value,
    ).toBe("A secret value can be at most 1024 bytes");
  });

  it("sends only typed secret values, by trimmed name", () => {
    expect(
      secretValuesToSave(
        [row("a", " TOKEN ", "", true), row("b", "PLAIN", "x")],
        { a: "s3cret", b: "ignored" },
      ),
    ).toEqual([{ name: "TOKEN", value: "s3cret" }]);
  });
});
