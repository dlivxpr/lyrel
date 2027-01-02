import { Buffer } from "buffer";
import { PluginBundleCache } from "lyrel-native";
import { utf8ByteLength } from "../slots/index";
import { safePluginErrorText } from "../ui/plugin_ui_client";
import {
  MAX_CLIENT_CONTRIBUTIONS_BYTES,
  type DeclarativeClientContributions,
  type ParseClientContributionsResult,
  type PluginBundleCacheLike,
} from "./specs";

const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);

export function hasForbiddenKeys(value: unknown, seen = new WeakSet<object>()): boolean {
  if (value === null || typeof value !== "object") return false;
  const obj = value as object;
  if (seen.has(obj)) return false;
  seen.add(obj);
  if (Array.isArray(obj)) {
    return obj.some((item) => hasForbiddenKeys(item, seen));
  }
  for (const key of Object.keys(obj)) {
    if (FORBIDDEN_KEYS.has(key)) return true;
    if (hasForbiddenKeys((obj as Record<string, unknown>)[key], seen)) return true;
  }
  return false;
}

export function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function extractErrorCode(err: unknown, fallback: string): string {
  const text = err instanceof Error ? err.message : String(err);
  if (text.includes("bundle_sha256_mismatch")) return "bundle_sha256_mismatch";
  const prefixMatch = text.match(/^([a-z0-9_]+):/);
  return prefixMatch ? prefixMatch[1] : fallback;
}

/**
 * Safely parses `clientContributionsJson`, enforcing:
 * - UTF-8 size limit (`<= 512 KiB`)
 * - Prototype-pollution protection (`__proto__`, `constructor`, `prototype`)
 * - Optional `(pluginId, sha256)` verification via `PluginBundleCache`
 */
export function parseClientContributionsJson(
  rawJson: string | null | undefined,
  options?: {
    pluginId?: string;
    expectedSha256?: string | null;
    apiVersion?: string | null;
    bundleCache?: PluginBundleCacheLike;
  },
): ParseClientContributionsResult {
  const cache = options?.bundleCache ?? PluginBundleCache;
  const pluginId = options?.pluginId?.trim() ?? "";
  const sha = options?.expectedSha256?.trim().toLowerCase() || null;

  let text = typeof rawJson === "string" ? rawJson : "";
  let sha256Verified = false;

  if (sha) {
    if (!pluginId) {
      return {
        ok: false,
        code: "invalid_plugin_id",
        message: "pluginId is required when verifying client bundle sha256.",
      };
    }
    try {
      const cachedBase64 = cache.getBase64(pluginId, sha);
      if (cachedBase64 !== null) {
        if (!text) {
          text = Buffer.from(cachedBase64, "base64").toString("utf8");
        }
        sha256Verified = true;
      } else {
        if (!text.trim()) {
          return {
            ok: false,
            code: "missing_client_contributions",
            message: `No client contributions payload available for "${pluginId}".`,
          };
        }
        if (utf8ByteLength(text) > MAX_CLIENT_CONTRIBUTIONS_BYTES) {
          return {
            ok: false,
            code: "oversized_contributions",
            message: `Client contributions exceed ${MAX_CLIENT_CONTRIBUTIONS_BYTES} UTF-8 bytes.`,
          };
        }
        const b64 = Buffer.from(text, "utf8").toString("base64");
        cache.putBase64(pluginId, sha, b64, options?.apiVersion ?? null);
        sha256Verified = true;
      }
    } catch (err) {
      return {
        ok: false,
        code: extractErrorCode(err, "bundle_sha256_mismatch"),
        message: safePluginErrorText(err),
      };
    }
  }

  if (!text.trim()) {
    return {
      ok: true,
      contributions: {},
      sha256Verified,
    };
  }

  if (utf8ByteLength(text) > MAX_CLIENT_CONTRIBUTIONS_BYTES) {
    return {
      ok: false,
      code: "oversized_contributions",
      message: `Client contributions exceed ${MAX_CLIENT_CONTRIBUTIONS_BYTES} UTF-8 bytes.`,
    };
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (err) {
    return {
      ok: false,
      code: "invalid_contributions_json",
      message: `Failed to parse client contributions JSON: ${safePluginErrorText(err)}`,
    };
  }

  if (!isPlainObject(parsed)) {
    return {
      ok: false,
      code: "invalid_contributions_shape",
      message: "Client contributions root must be a plain JSON object.",
    };
  }

  if (hasForbiddenKeys(parsed)) {
    return {
      ok: false,
      code: "forbidden_key",
      message: "Client contributions contain forbidden prototype keys.",
    };
  }

  return {
    ok: true,
    contributions: parsed as DeclarativeClientContributions,
    sha256Verified,
  };
}
