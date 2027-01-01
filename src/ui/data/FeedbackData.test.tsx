import { expect, open, test } from "nsh/test";
import { resolveStatusPillSpec } from "./StatusPill";

test("StatusPill danger and destructive tones resolve to status-danger semantic tokens", () => {
  for (const tone of ["destructive", "danger"] as const) {
    const spec = resolveStatusPillSpec(tone);
    expect(spec.container).toContain("bg-status-danger-tint");
    expect(spec.text).toBe("text-status-danger");
    expect(spec.dot).toBe("bg-status-dot-danger");
    expect(spec.iconTone).toBe("status-danger");
  }
});

test("FeedbackData desktop suite: Badge, StatusPill, Avatar, Surface, Separator, Empty, Skeleton, Spinner, ListItem, Toast, DataTable, Tree", async () => {
  const app = await open("./FeedbackDataFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.waitFor("id:badge-default");
  expect(app.texts()).toContain("Default");
  expect(app.texts()).toContain("Success");
  expect(app.texts()).toContain("Warning");
  expect(app.texts()).toContain("Info");
  expect(app.texts()).toContain("Error");
  expect(app.texts()).toContain("Connected");
  expect(app.texts()).toContain("Planning");
  expect(app.texts()).toContain("Moderate");
  expect(app.texts()).toContain("Dangerous");
  expect(app.texts()).toContain("AL");
  expect(app.accessibility("id:avatar-initials")?.label).toBe("Ada Lovelace");
  expect(app.layout("id:surface-card")?.height).toBeGreaterThan(20);
  expect(app.layout("id:sep-horizontal")?.height).toBeGreaterThanOrEqual(1);
  expect(app.layout("id:sep-vertical")?.width).toBeGreaterThanOrEqual(1);
  expect(app.texts()).toContain("No workspaces yet");
  expect(app.texts()).toContain("Create a workspace to get started.");
  await app.press("id:empty-action-btn");
  await app.waitFor("EmptyActions: 1");
  expect(app.layout("id:skeleton-line")?.width).toBe(120);
  expect(app.layout("id:skeleton-circle")?.width).toBe(32);
  expect(app.accessibility("id:spinner-default")?.role).toBe("progressbar");
  expect(app.accessibility("id:spinner-default")?.label).toBe("Loading items");

  // ListItem desktop density & actions.
  await app.waitFor("id:list-row-1");
  expect(app.layout("id:list-row-1")?.height ?? 0).toBeGreaterThanOrEqual(32);
  await expect(app.press("id:list-row-2-trigger")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_DISABLED",
  });
  await app.press("label:Copy explorer row");
  await app.waitFor("ListSelected: row-1 | Actions: 1");

  // Toast trigger -> visible -> dismiss stack.
  await app.waitFor("Toasts: 0");
  await app.press("role:button[Show toast]");
  await app.waitFor("Saved workspace");
  expect(app.texts()).toContain("Changes synced locally.");
  expect(app.accessibility("id:fixture-toast-toast-ok")?.role).toBe("status");
  const toastBox = app.layout("id:fixture-toast-toast-ok");
  expect(toastBox?.x ?? 0).toBeGreaterThan(800);
  expect(toastBox?.y ?? 0).toBeGreaterThan(600);
  await app.press("role:button[Show error toast]");
  await app.waitFor("Sync error");
  expect(app.accessibility("id:fixture-toast-toast-err")?.role).toBe("alert");
  await app.press("label:Dismiss error toast");
  await app.waitUntil(() => app.texts().includes("Toasts: 1"));
  await app.press("label:Dismiss saved toast");
  await app.waitUntil(() => app.texts().includes("Toasts: 0"));
  await app.press("role:button[Show toast]");
  await app.press("role:button[Show error toast]");
  await app.waitUntil(() => app.texts().includes("Toasts: 2"));
  await app.press("role:button[Dismiss all toasts]");
  await app.waitUntil(() => app.texts().includes("Toasts: 0"));

  // DataTable data / keyboard / loading / empty.
  await app.scroll("id:feedback-scroll", 700);
  await app.waitFor("id:fixture-table");
  expect(app.texts()).toContain("TableRow: 0 | Activated: none | Sort: none");
  await app.press("role:button[Focus table]");
  await app.keyboard.press("arrowDown");
  await app.waitUntil(() => app.texts().some((t) => t.includes("TableRow: 1")));
  await app.keyboard.press("enter");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Activated: 1")));
  await app.press("role:button[Table loading]");
  await app.waitFor("Fetching rows");
  expect(app.accessibility("id:fixture-table-loading >> role:progressbar")?.role).toBe("progressbar");
  await app.press("role:button[Table empty]");
  await app.waitFor("No table rows");
  expect(app.texts()).toContain("Add a row to inspect data.");

  // Tree keyboard expand / navigate / collapse / empty.
  await app.waitFor("id:fixture-tree");
  expect(app.texts()).toContain("TreeSelected: src | Expanded:  | Action: none");
  await app.press("role:button[Focus tree]");
  await app.keyboard.press("arrowRight");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Expanded: src")));
  await app.keyboard.press("arrowRight");
  await app.waitUntil(() => app.texts().some((t) => t.includes("TreeSelected: src/app.tsx")));
  await app.keyboard.press("enter");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Action: src/app.tsx")));
  await app.keyboard.press("arrowLeft");
  await app.waitUntil(() => app.texts().some((t) => t.includes("TreeSelected: src")));
  await app.keyboard.press("arrowLeft");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Expanded:  |")));
  await app.press("role:button[Toggle tree empty]");
  await app.waitFor("No tree files");
  expect(app.texts()).toContain("Directory is empty.");
});

test("FeedbackData mobile dark reducedMotion suite: ListItem density, Toast, Skeleton & Spinner", async () => {
  const mobile = await open("./FeedbackDataFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
    reducedMotion: true,
  });

  await mobile.waitFor("id:spinner-default");
  expect(mobile.accessibility("id:spinner-default")?.role).toBe("progressbar");
  expect(mobile.accessibility("id:spinner-reduced")?.label).toBe("Loading reduced");
  expect(mobile.layout("id:skeleton-line")?.height).toBe(14);
  await mobile.waitFor("id:list-row-1");
  expect(mobile.layout("id:list-row-1")?.height ?? 0).toBeGreaterThanOrEqual(44);
  await mobile.press("label:Copy explorer row");
  await mobile.waitFor("ListSelected: row-1 | Actions: 1");
  await mobile.waitFor("Toasts: 0");
  await mobile.press("role:button[Show toast]");
  await mobile.waitFor("Saved workspace");
  await mobile.press("label:Dismiss saved toast");
  await mobile.waitUntil(() => mobile.texts().includes("Toasts: 0"));
});

test("UI Gallery showcases all 12 feedback, surface, and data controls with bilingual copy and live Toast", async () => {
  const app = await open("../gallery/GalleryFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
  });

  await app.waitFor("Feedback, surfaces & data (12 controls)");
  expect(app.texts()).toContain("Toast & ToastStack");
  expect(app.texts()).toContain("Badge & StatusPill (ADE status & Mode tiers)");
  expect(app.texts()).toContain("DataTable (data / empty / loading / sort)");
  expect(app.texts()).toContain("Tree (keyboard expand / collapse / select)");
  await app.press("id:gallery-toast-trigger-success");
  await app.waitFor("Checks passed");
  await app.press("role:button[Dark]");
  await app.press("role:button[简体中文]");
  await app.waitFor("反馈、表面与数据集合控件（12 个）");
  expect(app.texts()).toContain("DataTable（数据 / 空态 / 加载态 / 排序）");
  expect(app.texts()).toContain("Tree（键盘展开 / 折叠 / 选择）");
});
