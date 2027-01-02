/** Custom command provider (ACP) form validation and JSON config codec. */
import {
  formatCustomArgsText,
  formatCustomEnvText,
  parseCustomEnvText,
  splitShellArgs,
} from "./shell_argv_env_parser";

export type CustomCommandProblem =
  | "empty"
  | "unclosedQuote"
  | "emptyArgument"
  | "homePath"
  | "assignment";

export function validateCustomAcpCommand(command: string): CustomCommandProblem | null {
  const trimmed = command.trim();
  if (!trimmed) return "empty";
  const parsed = splitShellArgs(trimmed);
  if (!parsed.ok) return parsed.problem;
  const first = parsed.tokens[0];
  if (!first) return "empty";
  if (first === "~" || first.startsWith("~/") || first.startsWith("~\\")) return "homePath";
  if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(first)) return "assignment";
  return null;
}

export interface CustomAcpFormValues {
  readonly command: string;
  readonly argsText: string;
  readonly envText: string;
  readonly credentialsDirEnv: string;
  readonly workspaceOnlyCatalog: boolean;
}

export function buildCustomAcpConfigJson(
  values: CustomAcpFormValues,
):
  | { ok: true; configJson: string }
  | { ok: false; problem?: CustomCommandProblem; error: string } {
  const cmdProblem = validateCustomAcpCommand(values.command);
  if (cmdProblem) {
    return {
      ok: false,
      problem: cmdProblem,
      error: cmdProblem === "empty" ? "Command is required" : cmdProblem,
    };
  }
  const cmdTokensRes = splitShellArgs(values.command.trim());
  if (!cmdTokensRes.ok || cmdTokensRes.tokens.length === 0) {
    return { ok: false, problem: "unclosedQuote", error: "Invalid command" };
  }
  const argsTokensRes = values.argsText.trim()
    ? splitShellArgs(values.argsText.trim())
    : { ok: true as const, tokens: [] as string[] };
  if (!argsTokensRes.ok) {
    return { ok: false, problem: argsTokensRes.problem, error: argsTokensRes.problem };
  }
  const envRes = parseCustomEnvText(values.envText);
  if (!envRes.ok) {
    return { ok: false, error: envRes.error };
  }

  const [executable, ...inlineArgs] = cmdTokensRes.tokens;
  const allArgs = [...inlineArgs, ...argsTokensRes.tokens];
  const cfg: Record<string, unknown> = {
    command: executable,
  };
  if (allArgs.length > 0) cfg.args = allArgs;
  if (Object.keys(envRes.env).length > 0) cfg.env = envRes.env;
  const credsEnv = values.credentialsDirEnv.trim();
  if (credsEnv) {
    if (credsEnv.includes("=") || credsEnv.includes("\0")) {
      return { ok: false, error: "Credentials dir env var name cannot contain '='" };
    }
    cfg.credentialsDirEnv = credsEnv;
  }
  if (values.workspaceOnlyCatalog) {
    cfg.workspaceOnlyCatalog = true;
  }
  return { ok: true, configJson: JSON.stringify(cfg, null, 2) };
}

export function parseCustomAcpConfigJson(configJson: string): CustomAcpFormValues {
  try {
    const parsed = JSON.parse(configJson || "{}") as Record<string, unknown>;
    let command = "";
    let inlineArgs: string[] = [];
    if (typeof parsed.command === "string") {
      command = parsed.command;
    } else if (Array.isArray(parsed.command)) {
      const strs = parsed.command.filter((x): x is string => typeof x === "string");
      command = strs[0] ?? "";
      inlineArgs = strs.slice(1);
    }
    const extraArgs = Array.isArray(parsed.args)
      ? parsed.args.filter((x): x is string => typeof x === "string")
      : [];
    const envObj: Record<string, string> = {};
    if (parsed.env && typeof parsed.env === "object" && !Array.isArray(parsed.env)) {
      for (const [k, v] of Object.entries(parsed.env as Record<string, unknown>)) {
        if (typeof v === "string") envObj[k] = v;
      }
    }
    return {
      command,
      argsText: formatCustomArgsText([...inlineArgs, ...extraArgs]),
      envText: formatCustomEnvText(envObj),
      credentialsDirEnv: typeof parsed.credentialsDirEnv === "string" ? parsed.credentialsDirEnv : "",
      workspaceOnlyCatalog: parsed.workspaceOnlyCatalog === true,
    };
  } catch {
    return {
      command: "",
      argsText: "",
      envText: "",
      credentialsDirEnv: "",
      workspaceOnlyCatalog: false,
    };
  }
}
