import fs from "node:fs";
import { CLOUD, signedInMarker } from "../../helpers/fakecloud";
import { byTestId, clickWhenShown, expectConnected, gone, shown } from "../../helpers/ui";

/** The step's Next, once it is enabled. */
async function next(): Promise<void> {
  const button = await shown("cloud-next");
  await button.waitForEnabled({ timeout: 15000 });
  await button.click();
}

async function fill(id: string, value: string): Promise<void> {
  await (await shown(id)).setValue(value);
}

// Runs without Docker: a fake `aws`, a fake portal and a fakekube (cloud wizard spec §12.5).
describe("cloud wizard", () => {
  it("adds an EKS cluster from the empty catalog, which connects with no consent dialog", async () => {
    await clickWhenShown("nav-catalog");
    await (await shown("catalog-add-cloud", 30000)).click();
    await shown("cloud-wizard");

    // Cloud: the fake aws is found.
    await browser.waitUntil(
      async () => (await (await shown("cloud-tool-aws")).getText()).includes("2.34.13"),
      { timeout: 15000, timeoutMsg: "the aws version never showed" },
    );
    await next();

    // Profile: a new SSO session.
    await clickWhenShown("cloud-new-session");
    await fill("cloud-session-name", CLOUD.session);
    await fill("cloud-session-url", CLOUD.startUrl);
    await clickWhenShown("cloud-session-create");
    await shown(`cloud-choice-session-${CLOUD.session}`);
    await next();

    // Sign in: the run succeeds and the wizard moves on by itself.
    expect(await (await shown("cloud-sign-in-status")).getText()).toBe("Not signed in");
    await clickWhenShown("cloud-sign-in");

    // Clusters: the one account and role are picked, and the name follows them.
    await browser.waitUntil(
      async () => (await (await shown("cloud-profile-name")).getValue()) === CLOUD.profile,
      { timeout: 15000, timeoutMsg: "the profile name was never suggested" },
    );
    await clickWhenShown("cloud-profile-save");
    const home = await shown(`cloud-region-${CLOUD.region}`, 30000);
    expect(await home.isSelected()).toBe(true);
    await clickWhenShown("cloud-list-clusters");
    await clickWhenShown(`cloud-cluster-check-${CLOUD.region}-${CLOUD.cluster}`);
    await next();

    // Review: the staged command and its profile.
    const context = await shown(`cloud-context-${CLOUD.cluster}`, 30000);
    expect(await context.getValue()).toBe(CLOUD.context);
    const wizard = await (await shown("cloud-wizard")).getText();
    expect(wizard).toContain("--region us-east-1 eks get-token --cluster-name web --output json");
    expect(wizard).toContain(`AWS_PROFILE=${CLOUD.profile}`);
    await clickWhenShown("cloud-add");
    await browser.waitUntil(
      async () => (await (await shown("cloud-result")).getText()) === "Added 1 cluster",
      { timeout: 30000, timeoutMsg: "the cluster was never added" },
    );
    await clickWhenShown("cloud-open");
    await gone("cloud-wizard");

    await expectConnected();
    expect(await byTestId("exec-consent-dialog").isExisting()).toBe(false);
  });

  it("offers Sign in again once the sign-in has expired, then reconnects", async () => {
    fs.rmSync(signedInMarker(), { force: true });
    await clickWhenShown("cluster-disconnect");
    await clickWhenShown("cluster-reconnect");
    const command = await shown("cluster-cloud-sign-in-command", 60000);
    expect(await command.getText()).toBe(`aws sso login --profile ${CLOUD.profile}`);
    await clickWhenShown("cluster-cloud-sign-in");
    await expectConnected();
  });
});
