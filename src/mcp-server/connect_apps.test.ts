import { expect, test } from "nsh/test";
import {
  buildConnectSnippet,
  buildGenericHttpMcpConfig,
  CONNECT_APPS,
  generateConnectGuides,
  resolveConnectAppGuide,
  shellWord,
  TOKEN_PLACEHOLDER,
  validatePublicUrl,
  validateTokenLabel,
  yamlString,
} from "./connect_apps";
import {
  expandMcpServerPreset,
  matchMcpServerPermissionPreset,
  MCP_SERVER_PERMISSION_PRESET_ORDER,
  MCP_SERVER_PERMISSION_PRESETS,
} from "./permissions";

test("MCP_SERVER_PERMISSION_PRESETS match Paseo v0.22.4 definitions exactly", () => {
  expect([...MCP_SERVER_PERMISSION_PRESET_ORDER]).toEqual([
    "read",
    "orchestrate",
    "full",
  ]);
  expect([...MCP_SERVER_PERMISSION_PRESETS.read]).toEqual([
    "daemon.read",
    "workspace.read",
  ]);
  expect([...MCP_SERVER_PERMISSION_PRESETS.orchestrate]).toEqual([
    "daemon.read",
    "workspace.read",
    "workspace.write",
  ]);
  expect([...MCP_SERVER_PERMISSION_PRESETS.full]).toEqual([
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
  ]);

  const expanded = expandMcpServerPreset("read");
  expanded.push("workspace.write");
  expect([...MCP_SERVER_PERMISSION_PRESETS.read]).toEqual([
    "daemon.read",
    "workspace.read",
  ]);
});

test("matchMcpServerPermissionPreset matches by exact set equality ignoring order and duplicates", () => {
  expect(
    matchMcpServerPermissionPreset(["workspace.read", "daemon.read", "daemon.read"]),
  ).toBe("read");
  expect(
    matchMcpServerPermissionPreset(["workspace.write", "daemon.read", "workspace.read"]),
  ).toBe("orchestrate");
  expect(
    matchMcpServerPermissionPreset([
      "automation.manage",
      "workspace.manage",
      "workspace.write",
      "workspace.read",
      "daemon.read",
    ]),
  ).toBe("full");

  expect(matchMcpServerPermissionPreset([])).toBe(null);
  expect(matchMcpServerPermissionPreset(["daemon.read"])).toBe(null);
  expect(
    matchMcpServerPermissionPreset([
      "daemon.read",
      "workspace.read",
      "access.manage",
    ]),
  ).toBe(null);
});

test("validatePublicUrl accepts https origins and loopback http origins, rejecting path/query/hash/userinfo/non-loopback http", () => {
  expect(validatePublicUrl("https://mcp.example.com")).toEqual({
    ok: true,
    normalized: "https://mcp.example.com",
  });
  expect(validatePublicUrl("https://mcp.example.com:8443/")).toEqual({
    ok: true,
    normalized: "https://mcp.example.com:8443",
  });
  expect(validatePublicUrl("  http://127.0.0.1:6789  ")).toEqual({
    ok: true,
    normalized: "http://127.0.0.1:6789",
  });
  expect(validatePublicUrl("http://localhost:6789")).toEqual({
    ok: true,
    normalized: "http://localhost:6789",
  });
  expect(validatePublicUrl("http://[::1]:6789")).toEqual({
    ok: true,
    normalized: "http://[::1]:6789",
  });

  // Rejected cases
  expect(validatePublicUrl("").ok).toBe(false);
  expect(validatePublicUrl("http://mcp.example.com").ok).toBe(false);
  expect(validatePublicUrl("http://192.168.1.10:6789").ok).toBe(false);
  expect(validatePublicUrl("https://mcp.example.com/mcp").ok).toBe(false);
  expect(validatePublicUrl("https://mcp.example.com?foo=bar").ok).toBe(false);
  expect(validatePublicUrl("https://mcp.example.com#section").ok).toBe(false);
  expect(validatePublicUrl("https://user:pass@mcp.example.com").ok).toBe(false);
  expect(validatePublicUrl("ftp://mcp.example.com").ok).toBe(false);
  expect(validatePublicUrl("https://mcp.example.com:0").ok).toBe(false);
  expect(validatePublicUrl("https://mcp.example.com:70000").ok).toBe(false);
  expect(validatePublicUrl("https://bad host.example.com").ok).toBe(false);
  expect(validatePublicUrl("https://mcp.example.com\nX-Inject: 1").ok).toBe(false);
  expect(validatePublicUrl(`https://${"a".repeat(2050)}.com`).ok).toBe(false);
});

test("validateTokenLabel trims valid labels and rejects empty, NUL, and overlong labels", () => {
  expect(validateTokenLabel("  CI Runner  ")).toEqual({
    ok: true,
    value: "CI Runner",
  });
  expect(validateTokenLabel("")).toEqual({ ok: false, reason: "empty" });
  expect(validateTokenLabel("   \t  ")).toEqual({ ok: false, reason: "empty" });
  expect(validateTokenLabel("bad\0label")).toEqual({ ok: false, reason: "nul" });
  expect(validateTokenLabel("a".repeat(101))).toEqual({ ok: false, reason: "too_long" });
  expect(validateTokenLabel("a".repeat(100))).toEqual({
    ok: true,
    value: "a".repeat(100),
  });
});

test("shellWord keeps safe words verbatim and POSIX single-quotes adversarial payloads", () => {
  expect(shellWord("https://mcp.example.com:8443/mcp")).toBe(
    "https://mcp.example.com:8443/mcp",
  );
  expect(shellWord("pmcp_0123456789abcdef_AbCdEf_-123")).toBe(
    "pmcp_0123456789abcdef_AbCdEf_-123",
  );

  // Adversarial shell metacharacters
  expect(shellWord("it's$(whoami)")).toBe("'it'\\''s$(whoami)'");
  expect(shellWord("https://evil.example/`id`/mcp")).toBe(
    "'https://evil.example/`id`/mcp'",
  );
  expect(shellWord("a b\nc;rm -rf /")).toBe("'a b\nc;rm -rf /'");
  expect(shellWord('Bearer "tok\\en"')).toBe("'Bearer \"tok\\en\"'");
  expect(shellWord("")).toBe("''");
});

test("yamlString produces valid YAML double-quoted scalar escaping all control and special chars", () => {
  const nasty = 'https://ex.test/mcp?a="1"\n  evil: true\\$(id)`x`\'y\'';
  const encoded = yamlString(nasty);
  expect(encoded.startsWith('"')).toBe(true);
  expect(encoded.endsWith('"')).toBe(true);
  expect(JSON.parse(encoded)).toBe(nasty);
  expect(encoded.includes("\n")).toBe(false);
});

test("buildGenericHttpMcpConfig produces valid JSON without unescaped characters", () => {
  const nastyUrl = 'https://ex.test/mcp?a="quote"&b=\\$(whoami)\n`id`';
  const nastyToken = 'pmcp_tok"\\\'$(id)`x`\nend';

  const withTok = buildGenericHttpMcpConfig(nastyUrl, nastyToken);
  const parsedWithTok = JSON.parse(withTok) as {
    mcpServers: { paseo: { url: string; headers?: { Authorization: string } } };
  };
  expect(parsedWithTok.mcpServers.paseo.url).toBe(nastyUrl);
  expect(parsedWithTok.mcpServers.paseo.headers?.Authorization).toBe(`Bearer ${nastyToken}`);

  const noTok = buildGenericHttpMcpConfig(nastyUrl, null);
  const parsedNoTok = JSON.parse(noTok) as {
    mcpServers: { paseo: { url: string; headers?: unknown } };
  };
  expect(parsedNoTok.mcpServers.paseo.url).toBe(nastyUrl);
  expect("headers" in parsedNoTok.mcpServers.paseo).toBe(false);
});

test("buildConnectSnippet safely escapes URL and token for Claude Code, Codex, Generic HTTP, Cursor, OpenClaw, and Hermes", () => {
  const hostileUrl = "https://ex.test/mcp?x='$(whoami)'`id`";
  const hostileToken = "tok'$(evil)\"\\`cmd`\nline2";

  // Claude Code token mode
  const claude = buildConnectSnippet("claude-code", {
    url: hostileUrl,
    mode: "token",
    token: hostileToken,
  });
  expect(claude.language).toBe("sh");
  expect(claude.snippet).toContain(shellWord(hostileUrl));
  expect(claude.snippet).toContain(shellWord(`Authorization: Bearer ${hostileToken}`));
  expect(claude.snippet).not.toContain(`--header Authorization: Bearer ${hostileToken}`);

  // Codex token mode vs signIn mode vs none mode
  const codexTok = buildConnectSnippet("codex", {
    url: hostileUrl,
    mode: "token",
    token: hostileToken,
  });
  expect(codexTok.snippet).toContain(`export PASEO_MCP_TOKEN=${shellWord(hostileToken)}`);
  expect(codexTok.snippet).toContain(`codex mcp add paseo --url ${shellWord(hostileUrl)} --bearer-token-env-var PASEO_MCP_TOKEN`);

  const codexOauth = buildConnectSnippet("codex", {
    url: hostileUrl,
    mode: "oauth",
  });
  expect(codexOauth.snippet).toBe(
    `codex mcp add paseo --url ${shellWord(hostileUrl)}\ncodex mcp login paseo`,
  );

  const codexNone = buildConnectSnippet("codex", {
    url: hostileUrl,
    mode: "none",
  });
  expect(codexNone.snippet).toBe(`codex mcp add paseo --url ${shellWord(hostileUrl)}`);

  // Generic HTTP MCP (valid JSON)
  const generic = buildConnectSnippet("generic-http", {
    url: hostileUrl,
    mode: "token",
    token: hostileToken,
  });
  expect(generic.language).toBe("json");
  const parsedGeneric = JSON.parse(generic.snippet) as {
    mcpServers: { paseo: { url: string; headers?: { Authorization: string } } };
  };
  expect(parsedGeneric.mcpServers.paseo.url).toBe(hostileUrl);
  expect(parsedGeneric.mcpServers.paseo.headers?.Authorization).toBe(`Bearer ${hostileToken}`);

  // OpenClaw token mode single-quotes JSON arg
  const openclaw = buildConnectSnippet("openclaw", {
    url: hostileUrl,
    mode: "token",
    token: hostileToken,
  });
  expect(openclaw.snippet).toContain("openclaw mcp set paseo '");
  expect(openclaw.snippet).not.toContain(`"url":"${hostileUrl}"\n`);

  // Hermes YAML escapes strings without raw newlines
  const hermes = buildConnectSnippet("hermes", {
    url: hostileUrl,
    mode: "token",
    token: hostileToken,
  });
  expect(hermes.language).toBe("yaml");
  expect(hermes.snippet).toContain(`    url: ${yamlString(hostileUrl)}`);
  expect(hermes.snippet).toContain(`      Authorization: ${yamlString(`Bearer ${hostileToken}`)}`);

  // Hermes OAuth mode
  const hermesOauth = buildConnectSnippet("hermes", {
    url: "https://mcp.example.com/mcp",
    mode: "oauth",
  });
  expect(hermesOauth.snippet).toContain("    auth: oauth");

  // Default placeholder when token omitted in token mode
  const guides = generateConnectGuides({
    url: "https://mcp.example.com/mcp",
    bearerTokens: true,
    oauth: false,
  });
  expect(guides.length).toBeGreaterThanOrEqual(3);
  const claudeGuide = guides.find((g) => g.clientId === "claude-code");
  expect(claudeGuide?.snippet).toContain(shellWord(`Authorization: Bearer ${TOKEN_PLACEHOLDER}`));
});

test("CONNECT_APPS and resolveConnectAppGuide enforce public/OAuth prerequisites and return accurate steps", () => {
  expect(CONNECT_APPS.map((a) => a.id)).toEqual([
    "claude",
    "chatgpt",
    "poke",
    "grok",
    "claude-code",
    "codex",
    "cursor",
    "openclaw",
    "hermes",
    "other",
  ]);

  // Remote client (Claude) blocks loopback HTTP as needs_public.
  const localBlocked = resolveConnectAppGuide({
    appId: "claude",
    url: "http://127.0.0.1:6789/mcp",
    bearerTokens: true,
    oauth: true,
  });
  expect(localBlocked.blocker).toBe("needs_public");

  // Remote client (ChatGPT) blocks public URL when OAuth is off as needs_signin.
  const oauthBlocked = resolveConnectAppGuide({
    appId: "chatgpt",
    url: "https://tunnel.example.com/mcp",
    bearerTokens: true,
    oauth: false,
    oauthSupported: true,
  });
  expect(oauthBlocked.blocker).toBe("needs_signin");

  // Remote client (Grok) with public URL + OAuth yields copyable OAuth prompt message.
  const grokReady = resolveConnectAppGuide({
    appId: "grok",
    url: "https://tunnel.example.com/mcp",
    bearerTokens: false,
    oauth: true,
    oauthSupported: true,
  });
  expect(grokReady.blocker).toBeNull();
  expect(grokReady.copyLabelKind).toBe("message");
  expect(grokReady.copyValue).toContain("https://tunnel.example.com/mcp");

  // Cursor local guide emits valid JSON config and token steps when bearerTokens enabled.
  const cursorGuide = resolveConnectAppGuide({
    appId: "cursor",
    url: "http://127.0.0.1:6789/mcp",
    bearerTokens: true,
    oauth: false,
  });
  expect(cursorGuide.blocker).toBeNull();
  expect(cursorGuide.stepsKey).toBe("mcpServer.connect.tokenSteps.cursor");
  expect(JSON.parse(cursorGuide.snippet ?? "{}").mcpServers.paseo.url).toBe(
    "http://127.0.0.1:6789/mcp",
  );
});
