/**
 * Structured embedded Changelog entries displayed in Settings → About.
 * Keep entries concise, factual, and free of raw HTML or raw colors.
 */

export interface ChangelogEntry {
  readonly version: string;
  readonly date: string;
  readonly title: string;
  readonly summary: string;
  readonly highlights: readonly string[];
}

export const CHANGELOG_ENTRIES: readonly ChangelogEntry[] = [
  {
    version: "0.1.0",
    date: "2026-12-28",
    title: "Phase 1 Release — Unified CLI, Notifications, Web & Diagnostics",
    summary:
      "Completes the native cross-platform Lyrel ADE baseline rebuilt on NSH 0.11.0 with a pure-Rust multi-role backend.",
    highlights: [
      "Unified multi-role lyrel binary with full CLI workflow parity and per-Host Ed25519 keys.",
      "Daemon notification routing with focus suppression, hidePreviews server redaction, Desktop Tray, and Mobile PushBridge.",
      "Skippable Onboarding wizard, two-layer redacted Diagnostics Center, About/Changelog, and Desktop nsh/updater integration.",
      "Embedded self-hosted Web UI bundle with --web-dir override and multi-stage non-root Dockerfile.",
      "Strict nsh.json capability allowlist with unified ERR_ACCESS_DENIED PermissionGuidance recovery.",
    ],
  },
  {
    version: "0.0.9",
    date: "2026-12-27",
    title: "Plugin System, Voice & Code Workflows",
    summary:
      "Added native Plugin runtime surfaces, realtime voice/dictation bridges, and full code review panels.",
    highlights: [
      "Plugin directory, trust confirmation, Git update preview-to-apply, logs drawer, and sandboxed HtmlFrame panels.",
      "Composer dictation and floating/Sheet Realtime Voice controls with barge-in status indicators.",
      "Explorer sidebar, DiffView annotations, Editor stale-write protection, and Forge Change request panels.",
      "Usage analytics charts, external MCP Server approval/token management, and Relay E2EE pairing.",
    ],
  },
];
