import { SvgIcon } from "lyrel-native";
import { expect, open, test } from "nsh/test";
import { resolveFileIconKind } from "./FileIcon";
import { resolveBuiltinProviderIcon } from "./ProviderIcon";

test("pure icon resolvers map extensions, lockfiles, folders, and provider aliases", () => {
  expect(resolveFileIconKind("App.tsx")).toBe("tsx");
  expect(resolveFileIconKind("src/index.ts")).toBe("ts");
  expect(resolveFileIconKind("lib.rs")).toBe("rs");
  expect(resolveFileIconKind("Cargo.lock")).toBe("lock");
  expect(resolveFileIconKind("nsh.lock")).toBe("lock");
  expect(resolveFileIconKind(".gitignore")).toBe("git");
  expect(resolveFileIconKind("locales/zh-CN.yml")).toBe("yml");
  expect(resolveFileIconKind("locales/en.yaml")).toBe("yml");
  expect(resolveFileIconKind("unknown.xyz")).toBe("file");
  expect(resolveFileIconKind("src", true)).toBe("folder");

  expect(resolveBuiltinProviderIcon("Claude")).toBe("claude");
  expect(resolveBuiltinProviderIcon("claude-acp")).toBe("claude");
  expect(resolveBuiltinProviderIcon("openai")).toBe("codex");
  expect(resolveBuiltinProviderIcon("github-copilot-cli")).toBe("copilot");
  expect(resolveBuiltinProviderIcon("oh-my-pi")).toBe("omp");
  expect(resolveBuiltinProviderIcon("mistral-vibe")).toBe("vibe");
  expect(resolveBuiltinProviderIcon("muse-code")).toBe("muse");
  expect(resolveBuiltinProviderIcon("fx")).toBe("fx");
  expect(resolveBuiltinProviderIcon("trae")).toBe("trae");
  expect(resolveBuiltinProviderIcon("hoplite")).toBe("hoplite");
  expect(resolveBuiltinProviderIcon("cursor")).toBe("cursor");
  expect(resolveBuiltinProviderIcon("kimi")).toBe("kimi");
  expect(resolveBuiltinProviderIcon("goose")).toBe("goose");
  expect(resolveBuiltinProviderIcon("hermes")).toBe("hermes");
  expect(resolveBuiltinProviderIcon("kiro")).toBe("kiro");
  expect(resolveBuiltinProviderIcon("gemini")).toBe("gemini");
  expect(resolveBuiltinProviderIcon("nonexistent")).toBe("generic");
});

test("LUCIDE_ICONS includes every Paseo Lucide icon family member", async () => {
  const { LUCIDE_ICONS } = await import("./Icon");
  const expectedPaseoIcons = [
    "activity",
    "circle-check",
    "circle-x",
    "discord",
    "ellipsis",
    "ellipsis-vertical",
    "git-commit-horizontal",
    "git-merge",
    "git-pull-request",
    "github",
    "package",
    "qr-code",
    "refresh-ccw",
    "rocket",
    "send",
    "sliders-horizontal",
    "triangle-alert",
    "workflow",
  ] as const;
  for (const name of expectedPaseoIcons) {
    expect(LUCIDE_ICONS[name]).toBeDefined();
  }
});

test("Desktop Windows gallery renders all three icon families and blocks malicious SVG sample", async () => {
  const app = await open("../gallery/GalleryFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
  });

  await app.waitFor("Icons (Lucide / File / Provider)");
  await app.waitFor("Fallback: script elements are not allowed");

  expect(app.accessibility("id:gallery-provider-valid-svg")?.description).toBe("custom-svg");
  expect(app.accessibility("id:gallery-provider-malicious-svg")?.description).toBe(
    "fallback:script elements are not allowed",
  );
  expect(app.accessibility("id:gallery-provider-malicious-svg")?.label).toBe(
    "untrusted-plugin (fallback icon)",
  );

  // Also verify dark appearance keeps gallery icons mounted cleanly.
  await app.press("role:button[Dark]");
  await app.waitFor("Fallback: script elements are not allowed");
});

test("ProviderIcon rejects every malicious SVG class across TSX -> lyrel-native and falls back", async () => {
  const app = await open("./IconsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
  });

  await app.waitFor("id:icon-check");
  expect(app.accessibility("id:brand-mark-badge")?.label).toBe("Lyrel badge");
  expect(app.accessibility("id:brand-mark-mono")?.label).toBe("Lyrel mark");
  expect(app.accessibility("id:icon-check")?.label).toBe("Done");
  expect(app.accessibility("id:file-rs")?.label).toBe("Rust file");
  expect(app.accessibility("id:file-folder")?.label).toBe("Folder");

  expect(app.accessibility("id:provider-builtin-claude")?.description).toBe("builtin:claude");
  expect(app.accessibility("id:provider-builtin-unknown")?.description).toBe("builtin:generic");
  expect(app.accessibility("id:provider-custom-valid")?.description).toBe("custom-svg");

  const expectedFallbacks: readonly [string, string][] = [
    ["bad-script", "script elements are not allowed"],
    ["bad-script-compact", "script elements are not allowed"],
    ["bad-onload", "event-handler attributes are not allowed"],
    ["bad-foreign-object", "foreignObject elements are not allowed"],
    ["bad-style", "style elements are not allowed"],
    ["bad-javascript-url", "javascript URLs are not allowed"],
    ["bad-external-href", "external href references are not allowed"],
    ["bad-external-xlink", "external href references are not allowed"],
  ];

  for (const [id, reason] of expectedFallbacks) {
    await app.waitUntil(
      () => app.accessibility(`id:provider-${id}`)?.description === `fallback:${reason}`,
    );
    expect(app.accessibility(`id:provider-${id}`)?.label).toBe(`${id} (fallback icon)`);
  }

  await app.waitUntil(() =>
    Boolean(
      app
        .accessibility("id:provider-bad-malformed")
        ?.description?.startsWith("fallback:malformed SVG XML"),
    ),
  );

  // Confirm valid custom SVG passed sanitization cleanly without fallback.
  expect(() =>
    SvgIcon.validate('<svg viewBox="0 0 24 24"><path d="M0 0h24v24z"/></svg>'),
  ).not.toThrow();
  expect(() => SvgIcon.sanitize("<svg><script/></svg>")).toThrow(/script elements are not allowed/);
  expect(() => SvgIcon.sanitize("<svg>" + " ".repeat(64 * 1024) + "</svg>")).toThrow(/exceeds 64 KiB/);
});

test("Mobile iOS viewport renders icon trio and blocks malicious SVGs cleanly", async () => {
  const app = await open("./IconsFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "light",
  });

  await app.waitFor("id:provider-custom-valid");
  expect(app.accessibility("id:provider-custom-valid")?.description).toBe("custom-svg");
  await app.waitUntil(
    () =>
      app.accessibility("id:provider-bad-script-compact")?.description ===
      "fallback:script elements are not allowed",
  );
  await app.waitUntil(
    () =>
      app.accessibility("id:provider-bad-external-href")?.description ===
      "fallback:external href references are not allowed",
  );
});
