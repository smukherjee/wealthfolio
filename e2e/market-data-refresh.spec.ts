import { uniqueName } from "./api";
import { expect, test } from "./fixtures";
import { BASE_URL, completeOnboardingIfNeeded, gotoAppPath } from "./helpers";

test("manual price refresh is visible and full fetch remains available in RTL", async ({
  page,
}) => {
  test.setTimeout(120_000);
  await completeOnboardingIfNeeded(page);
  let assetId: string | undefined;

  try {
    await gotoAppPath(page, "/?dir=rtl");
    const dashboardToggle = page.getByRole("switch", {
      name: "Automatically refresh prices",
    });
    await expect(dashboardToggle).toBeChecked();
    await dashboardToggle.click();
    await expect(dashboardToggle).not.toBeChecked();
    await expect(page.getByText("Manual prices", { exact: true })).toBeVisible();
    await expect
      .poll(async () => {
        const response = await page.request.get(`${BASE_URL}/api/v1/market-data/auto-refresh`);
        return response.ok() ? response.json() : null;
      })
      .toBe(false);

    const created = await page.request.post(`${BASE_URL}/api/v1/assets`, {
      data: {
        kind: "INVESTMENT",
        name: uniqueName("Manual refresh"),
        displayCode: "ASME.DE",
        quoteMode: "MARKET",
        quoteCcy: "EUR",
        instrumentType: "EQUITY",
        instrumentSymbol: "ASME.DE",
        instrumentExchangeMic: "XETR",
      },
    });
    expect(created.ok()).toBeTruthy();
    assetId = (await created.json()).id;

    const before = await page.request.get(
      `${BASE_URL}/api/v1/market-data/quotes/history?symbol=${assetId}`,
    );
    expect(before.ok()).toBeTruthy();
    expect(await before.json()).toEqual([]);

    await gotoAppPath(page, "/holdings?dir=rtl");
    await expect(page.getByText("Manual prices", { exact: true })).toBeVisible();
    await gotoAppPath(page, "/settings/market-data?dir=rtl");
    await expect(page.getByText("Manual prices", { exact: true })).toBeVisible();

    await gotoAppPath(page, "/?dir=rtl");
    await page.getByRole("button", { name: "More options", exact: true }).click();
    await expect(page.getByText("Fetch all data", { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");

    await gotoAppPath(page, "/settings/market-data?dir=rtl");
    const request = page.waitForRequest((candidate) => {
      if (candidate.method() !== "POST" || !candidate.url().endsWith("/market-data/sync")) {
        return false;
      }
      const body = candidate.postDataJSON();
      return body.refetchAll === true && !("assetIds" in body);
    });
    await page.getByRole("button", { name: "Fetch all data", exact: true }).last().click();
    await request;

    await expect
      .poll(async () => {
        const history = await page.request.get(
          `${BASE_URL}/api/v1/market-data/quotes/history?symbol=${assetId}`,
        );
        return history.ok() ? (await history.json()).length : 0;
      })
      .toBeGreaterThan(0);
  } finally {
    await page.request.put(`${BASE_URL}/api/v1/market-data/auto-refresh`, {
      data: { enabled: true },
    });
    if (assetId) await page.request.delete(`${BASE_URL}/api/v1/assets/${assetId}`);
  }
});
