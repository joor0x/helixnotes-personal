import { test, expect } from '@playwright/test';
let errors:string[];
test.beforeEach(async({page})=>{errors=[];page.on('pageerror',e=>errors.push(e.message));page.on('console',m=>{if(m.type()==='error')errors.push(m.text());});});
test.afterEach(()=>{expect(errors).toEqual([]);});
const result="## \ud83c\udf7d\ufe0f Restaurants\n\n### Restaurant Abarka (Barcelona)\n- **Tipus de cuina:** Menjar afric\u00e0\n- **Ubicaci\u00f3:** Barcelona\n- **Notes:**\n\n## \ud83e\udd7e Rutes\n\n### [Nom de la ruta]\n- **Zona:**\n- **Dist\u00e0ncia / Durada:**\n- **Dificultat:**\n- **Notes:**\n\n## \u2708\ufe0f Viatges\n\n### [Destinaci\u00f3]\n- **Quan:**\n- **Durada:**\n- **Qu\u00e8 veure / fer:**\n- **Notes:**\n\n## \ud83d\ude97 Escapades\n\n### [Lloc]\n- **Dist\u00e0ncia des de casa:**\n- **Ideal per a:** (cap de setmana, un dia, etc.)\n- **Qu\u00e8 veure / fer:**\n- **Notes:**\n\n## \ud83d\udca1 Idees pendents\n\n- [ ] \n- [ ] ";
for (const mode of ['selection','whole']) test(`Replace applies the AI result (${mode})`,async({page})=>{
  await page.goto('/?fixture=ai');
  const pm=page.locator('.ProseMirror');await expect(pm).toContainText('menjar');
  if(mode==='selection'){await pm.click();await page.keyboard.press('Control+a');}
  await page.evaluate(()=>(window as any).aiFixture.open());
  await page.locator('.ai-menu-item').first().click();
  await page.waitForTimeout(100);
  await page.evaluate(r=>(window as any).aiFixture.stream(r),result);
  await page.locator('.ai-action-btn.apply').click();
  await page.waitForTimeout(500);
  await expect(page.locator('.ai-result-body')).toHaveCount(0);
  expect(await page.evaluate(()=>(window as any).aiFixture.body())).toContain('Tipus de cuina');
});
for (const mode of ['selection','whole']) test(`Replace after typing and autosave (${mode})`,async({page})=>{
  await page.goto('/?fixture=ai');
  const pm=page.locator('.ProseMirror');await expect(pm).toContainText('menjar');
  await pm.click();await page.keyboard.press('End');await page.keyboard.type(' hola');
  if(mode==='selection'){await page.keyboard.press('Control+a');}
  await page.evaluate(()=>(window as any).aiFixture.open());
  await page.locator('.ai-menu-item').first().click();
  await page.waitForTimeout(4000);
  await page.evaluate(r=>(window as any).aiFixture.stream(r),result);
  await page.locator('.ai-action-btn.apply').click();
  await page.waitForTimeout(500);
  await expect(page.locator('.ai-result-body')).toHaveCount(0);
  expect(await page.evaluate(()=>(window as any).aiFixture.body())).toContain('Tipus de cuina');
});
