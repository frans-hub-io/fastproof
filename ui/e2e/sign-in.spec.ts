import { expect, test } from '@playwright/test';

test('a refused single sign-on ends on the sign-in page with a message', async ({ page }, info) => {
  await page.addInitScript(() => {
    localStorage.setItem('fastproof-mock-role', 'signed-out');
  });
  for (const width of [1280, 375]) {
    await page.setViewportSize({ width, height: 800 });
    await page.goto('/?loginError=identity_conflict');
    await expect(page).toHaveURL(/\/sign-in\?return=%2F&loginError=identity_conflict$/);
    await expect(page.getByTestId('sign-in-error')).toContainText('Ask your FastProof administrator to check your user name');
    await expect(page.getByTestId('sign-in-sso')).toHaveAttribute('href', '/auth/login?return=%2F');
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(1);
    await page.screenshot({ path: info.outputPath(`sign-in-${String(width)}.png`) });
  }
  await page.goto('/?loginError=Call%20555-0100');
  await expect(page.getByTestId('sign-in-error')).toContainText('The sign-in did not work');
  await expect(page.locator('body')).not.toContainText('555-0100');
});
