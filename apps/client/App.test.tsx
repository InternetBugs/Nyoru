import { expect, open, test } from "nsh/test";

test("renders the native workspace shell", async () => {
  const app = await open("./App.tsx");
  expect(app.texts()).toContain("Nyoru");
  expect(app.texts()).toContain("Native Shell client");
  expect(app.texts()).toContain("打开一个终端");
  expect(app.texts()).toContain("发送请求");
});
