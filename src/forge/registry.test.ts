import { expect, test } from "nsh/test";
import {
  formatChangeRequestRef,
  formatForgeWebRef,
  getChangeRequestAbbrev,
  getChangeRequestNoun,
  getCheckTraitMeta,
  getForgeLogic,
  getForgeSignInHint,
  hydrateForgeDefinitions,
  listForgeLogic,
  registerForgeLogic,
} from "./brand_registry";
import {
  parseForgeCheckDetails,
  parseForgeRpcError,
  parseForgeSearchResults,
  parseForgeStatus,
  parseForgeTimeline,
} from "./response_normalizer";

test("pure Forge logic registry exposes all 5 brands with PR/MR terminology and CLI sign-in hints", () => {
  const all = listForgeLogic();
  expect(all.length >= 5).toBe(true);

  expect(getChangeRequestAbbrev("github")).toBe("PR");
  expect(getChangeRequestNoun("github")).toBe("pull request");
  expect(formatChangeRequestRef("github", 123)).toBe("#123");
  expect(getForgeSignInHint("github")).toBe("gh auth login");
  expect(getForgeSignInHint("github", "ghe.internal.example")).toBe(
    "gh auth login --hostname ghe.internal.example",
  );

  expect(getChangeRequestAbbrev("gitlab")).toBe("MR");
  expect(getChangeRequestNoun("gitlab")).toBe("merge request");
  expect(formatChangeRequestRef("gitlab", 123)).toBe("!123");
  expect(getForgeSignInHint("gitlab")).toBe("glab auth login");
  expect(getForgeSignInHint("gitlab", "git.corp.internal")).toBe(
    "glab auth login --hostname git.corp.internal",
  );

  for (const brand of ["gitea", "forgejo", "codeberg"] as const) {
    expect(getForgeLogic(brand).adapterFamily).toBe("gitea");
    expect(getChangeRequestAbbrev(brand)).toBe("PR");
    expect(formatChangeRequestRef(brand, 15)).toBe("#15");
    expect(getForgeSignInHint(brand)).toBe("tea login add");
  }
  expect(getForgeSignInHint("codeberg", "https://codeberg.org")).toBe(
    "tea login add --url https://codeberg.org",
  );
});

test("registerForgeLogic and hydrateForgeDefinitions support open extensibility", () => {
  registerForgeLogic({
    id: "custom-forge",
    displayName: "Custom Forge",
    adapterFamily: "gitea",
    changeRequestAbbrev: "CR",
    changeRequestNoun: "change request",
    changeRequestNumberPrefix: "~",
    issueNumberPrefix: "#",
    iconKind: "custom-forge",
    signIn: {
      cli: "cforge",
      loginArgs: ["login"],
      hostFlag: "--host",
      commandHint: "cforge login",
    },
    cloudHosts: ["custom.example"],
  });

  expect(getChangeRequestAbbrev("custom-forge")).toBe("CR");
  expect(formatChangeRequestRef("custom-forge", 7)).toBe("~7");
  expect(getForgeSignInHint("custom-forge", "self.custom.example")).toBe(
    "cforge login --host self.custom.example",
  );

  hydrateForgeDefinitions([
    {
      id: "gitlab",
      displayName: "GitLab",
      adapterFamily: "gitlab",
      changeRequestAbbrev: "MR",
      changeRequestNoun: "merge request",
      changeRequestNumberPrefix: "!",
      issueNumberPrefix: "#",
      iconKind: "gitlab",
      signIn: {
        cli: "glab",
        loginArgs: ["auth", "login"],
        hostFlag: "--hostname",
        commandHint: "glab auth login",
      },
      cloudHosts: ["gitlab.com"],
    },
  ]);
  expect(formatChangeRequestRef("gitlab", 9)).toBe("!9");
});

test("CI check trait metadata handles manual, action_required, warning, and open unknown traits", () => {
  const manual = getCheckTraitMeta("manual");
  expect(manual.labelKey).toBe("forgePanel.traits.manual");
  expect(manual.badgeVariant).toBe("info");

  const action = getCheckTraitMeta("action_required");
  expect(action.labelKey).toBe("forgePanel.traits.actionRequired");
  expect(action.badgeVariant).toBe("warning");

  const warn = getCheckTraitMeta("warning");
  expect(warn.labelKey).toBe("forgePanel.traits.warning");
  expect(warn.badgeVariant).toBe("warning");

  const unknown = getCheckTraitMeta("requires_canary");
  expect(unknown.labelKey).toBeNull();
  expect(unknown.fallbackLabel).toBe("requires_canary");
  expect(unknown.badgeVariant).toBe("outline");
});

test("parseForgeStatus normalizes GitHub, GitLab, and Codeberg/Gitea payloads including fork forgeWeb", () => {
  const gh = parseForgeStatus({
    payload: {
      forge: "github",
      adapterFamily: "github",
      displayName: "GitHub",
      changeRequestAbbrev: "PR",
      changeRequestNumberPrefix: "#",
      host: "github.com",
      repository: "forker/core",
      forgeWeb: {
        host: "github.com",
        referenceRepository: "upstream/core",
      },
      authenticated: true,
      probeBlocked: false,
      autoArchivedWorkspaces: ["ws_auto_1"],
      pullRequest: {
        number: 42,
        reference: "#42",
        title: "Add feature",
        url: "https://github.com/upstream/core/pull/42",
        state: "open",
        draft: false,
        headRef: "feat/demo",
        headSha: "1111111111111111111111111111111111111111",
        baseRef: "main",
        mergeable: true,
        autoMergeEnabled: true,
        autoMergeMethod: "squash",
        author: "alice",
        checks: [
          {
            name: "manual-deploy",
            state: "pending",
            checkId: "101",
            traits: ["manual"],
          },
          {
            name: "lint",
            state: "failure",
            checkId: "102",
            traits: ["action_required"],
          },
        ],
      },
    },
  });

  expect(gh.forge).toBe("github");
  expect(gh.changeRequestAbbrev).toBe("PR");
  expect(formatForgeWebRef(gh)).toBe("upstream/core#42");
  expect(gh.pullRequest?.reference).toBe("#42");
  expect(gh.pullRequest?.autoMergeEnabled).toBe(true);
  expect(gh.pullRequest?.autoMergeMethod).toBe("squash");
  expect(gh.pullRequest?.checks.length).toBe(2);
  expect(gh.autoArchivedWorkspaces).toEqual(["ws_auto_1"]);

  const gl = parseForgeStatus({
    forge: "gitlab",
    adapterFamily: "gitlab",
    host: "gitlab.com",
    repository: "forker/app",
    forgeWeb: {
      host: "gitlab.com",
      referenceRepository: "upstream/app",
    },
    authenticated: true,
    pullRequest: {
      number: 7,
      title: "Refactor pipeline",
      url: "https://gitlab.com/upstream/app/-/merge_requests/7",
      state: "open",
      headRef: "feat/gl",
      headSha: "2222222222222222222222222222222222222222",
      baseRef: "main",
      author: "bob",
      checks: [
        {
          name: "security-scan",
          state: "failure",
          checkId: "555",
          traits: ["warning"],
        },
      ],
    },
  });

  expect(gl.forge).toBe("gitlab");
  expect(gl.changeRequestAbbrev).toBe("MR");
  expect(gl.changeRequestNumberPrefix).toBe("!");
  expect(gl.pullRequest?.reference).toBe("!7");
  expect(formatForgeWebRef(gl)).toBe("upstream/app!7");

  const cb = parseForgeStatus({
    forge: "codeberg",
    adapterFamily: "gitea",
    host: "codeberg.org",
    repository: "org/lib",
    forgeWeb: {
      host: "codeberg.org",
      referenceRepository: "upstream/lib",
    },
    authenticated: true,
    forgeSpecific: { forge: "gitea", brand: "codeberg" },
    pullRequest: {
      number: 15,
      title: "Fix tea bug",
      url: "https://codeberg.org/upstream/lib/pulls/15",
      state: "open",
    },
  });
  expect(cb.forge).toBe("codeberg");
  expect(cb.adapterFamily).toBe("gitea");
  expect(formatForgeWebRef(cb)).toBe("upstream/lib#15");
});

test("parseForgeTimeline normalizes GitHub, GitLab, and Gitea conversation shapes", () => {
  const ghItems = parseForgeTimeline({
    payload: {
      forge: "github",
      number: 42,
      timeline: {
        comments: [{ id: "c1", body: "Looks great", author: { login: "bob" }, createdAt: "2026-12-27T00:00:00Z" }],
        reviews: [{ id: "r1", state: "APPROVED", body: "Ship it", author: { login: "carol" } }],
        commits: [{ oid: "abcdef1234567890", messageHeadline: "feat: demo" }],
      },
    },
  });
  expect(ghItems.length).toBe(3);
  expect(ghItems.some((i) => i.kind === "comment" && i.body === "Looks great")).toBe(true);
  expect(ghItems.some((i) => i.kind === "review" && i.state === "APPROVED")).toBe(true);
  expect(ghItems.some((i) => i.kind === "commit" && i.body.includes("abcdef1"))).toBe(true);

  const glItems = parseForgeTimeline({
    forge: "gitlab",
    number: 7,
    timeline: [{ id: 1, body: "Ship it!", author: { username: "bob" }, created_at: "2026-12-27T01:00:00Z" }],
  });
  expect(glItems.length).toBe(1);
  expect(glItems[0].author).toBe("bob");
  expect(glItems[0].body).toBe("Ship it!");

  const giteaItems = parseForgeTimeline({
    forge: "codeberg",
    number: 15,
    timeline: [{ id: 10, type: "comment", body: "Nice patch", user: { login: "carol" } }],
  });
  expect(giteaItems.length).toBe(1);
  expect(giteaItems[0].author).toBe("carol");
  expect(giteaItems[0].body).toBe("Nice patch");
});

test("parseForgeSearchResults and parseForgeCheckDetails normalize all 3 adapter families", () => {
  const ghSearch = parseForgeSearchResults({
    payload: {
      forge: "github",
      results: [
        { number: 42, title: "Add feature", url: "https://github.com/o/r/pull/42", state: "open", isDraft: false, headRefName: "feat/demo", author: { login: "alice" } },
      ],
    },
  });
  expect(ghSearch.forge).toBe("github");
  expect(ghSearch.items[0].reference).toBe("#42");
  expect(ghSearch.items[0].headRef).toBe("feat/demo");
  expect(ghSearch.items[0].author).toBe("alice");

  const glSearch = parseForgeSearchResults({
    forge: "gitlab",
    results: [
      { iid: 7, title: "Refactor pipeline", web_url: "https://gitlab.com/o/r/-/merge_requests/7", state: "opened", draft: true, source_branch: "feat/gl", author: { username: "bob" } },
    ],
  });
  expect(glSearch.forge).toBe("gitlab");
  expect(glSearch.items[0].number).toBe(7);
  expect(glSearch.items[0].reference).toBe("!7");
  expect(glSearch.items[0].state).toBe("draft");
  expect(glSearch.items[0].headRef).toBe("feat/gl");

  const details = parseForgeCheckDetails({
    payload: {
      forge: "github",
      traits: ["manual", "action_required"],
      details: {
        id: 101,
        name: "manual-deploy",
        status: "waiting_for_approval",
        conclusion: "action_required",
        output: { title: "Needs review", summary: "Approve deploy" },
      },
    },
  });
  expect(details.traits).toEqual(["manual", "action_required"]);
  expect(details.title).toBe("Needs review");
  expect(details.summary).toBe("Approve deploy");
  expect(details.status).toBe("waiting_for_approval");
});

test("parseForgeRpcError humanizes daemon RPC JSON errors and detects forge_not_detected", () => {
  const err = new Error(
    'RPC_ERROR: {"code":"RPC_ERROR","message":"no supported forge remote found for repository","serverId":"srv_42","requestId":"req_84","daemonCode":"forge_not_detected","retryable":false}',
  );
  const parsed = parseForgeRpcError(err);
  expect(parsed.isNoRemote).toBe(true);
  expect(parsed.daemonCode).toBe("forge_not_detected");
  expect(parsed.message).toBe("no supported forge remote found for repository");

  const generic = parseForgeRpcError("Error: RPC_ERROR: {\"code\":\"RPC_ERROR\",\"message\":\"rate limit exceeded\"}");
  expect(generic.isNoRemote).toBe(false);
  expect(generic.message).toBe("rate limit exceeded");
});
