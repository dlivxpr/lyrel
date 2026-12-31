import { computed, effect, Image, token, View, type ImageAsset, type JSX } from "nsh";
import { SvgIcon } from "lyrel-native";
import { currentDensity } from "../density";
import type { IconSize, IconTone } from "./Icon";
import antigravityIcon from "./assets/provider/antigravity.svg";
import claudeIcon from "./assets/provider/claude.svg";
import codexIcon from "./assets/provider/codex.svg";
import copilotIcon from "./assets/provider/copilot.svg";
import cursorIcon from "./assets/provider/cursor.svg";
import fxIcon from "./assets/provider/fx.svg";
import geminiIcon from "./assets/provider/gemini.svg";
import genericIcon from "./assets/provider/generic.svg";
import gooseIcon from "./assets/provider/goose.svg";
import hermesIcon from "./assets/provider/hermes.svg";
import hopliteIcon from "./assets/provider/hoplite.svg";
import kimiIcon from "./assets/provider/kimi.svg";
import kiroIcon from "./assets/provider/kiro.svg";
import museIcon from "./assets/provider/muse.svg";
import ompIcon from "./assets/provider/omp.svg";
import opencodeIcon from "./assets/provider/opencode.svg";
import piIcon from "./assets/provider/pi.svg";
import traeIcon from "./assets/provider/trae.svg";
import vibeIcon from "./assets/provider/vibe.svg";

/** Built-in static SVG marks for core Provider and Usage source identifiers. */
export const PROVIDER_ICON_ASSETS = {
  claude: claudeIcon,
  codex: codexIcon,
  copilot: copilotIcon,
  opencode: opencodeIcon,
  pi: piIcon,
  omp: ompIcon,
  antigravity: antigravityIcon,
  vibe: vibeIcon,
  muse: museIcon,
  fx: fxIcon,
  trae: traeIcon,
  hoplite: hopliteIcon,
  cursor: cursorIcon,
  kimi: kimiIcon,
  goose: gooseIcon,
  hermes: hermesIcon,
  kiro: kiroIcon,
  gemini: geminiIcon,
  generic: genericIcon,
} satisfies Record<string, ImageAsset>;

/** Canonical built-in Provider / Usage source icon keys. */
export type BuiltinProviderIconName = keyof typeof PROVIDER_ICON_ASSETS;

const PROVIDER_ALIASES: Record<string, BuiltinProviderIconName> = {
  claude: "claude",
  "claude-acp": "claude",
  "claude-code": "claude",
  anthropic: "claude",
  codex: "codex",
  "codex-acp": "codex",
  openai: "codex",
  copilot: "copilot",
  "github-copilot": "copilot",
  "github-copilot-cli": "copilot",
  opencode: "opencode",
  "open-code": "opencode",
  pi: "pi",
  "pi-acp": "pi",
  omp: "omp",
  "oh-my-pi": "omp",
  antigravity: "antigravity",
  agy: "antigravity",
  vibe: "vibe",
  "mistral-vibe": "vibe",
  mistral: "vibe",
  muse: "muse",
  "muse-code": "muse",
  fx: "fx",
  trae: "trae",
  traecli: "trae",
  "trae-cli": "trae",
  hoplite: "hoplite",
  cursor: "cursor",
  kimi: "kimi",
  moonshot: "kimi",
  goose: "goose",
  hermes: "hermes",
  kiro: "kiro",
  gemini: "gemini",
  google: "gemini",
  generic: "generic",
};

/** Maps a raw provider or usage-source identifier to its built-in icon key. */
export function resolveBuiltinProviderIcon(provider: string): BuiltinProviderIconName {
  const key = provider.trim().toLowerCase();
  return PROVIDER_ALIASES[key] ?? "generic";
}

interface SanitizedCustomSvg {
  uri: string | null;
  fallbackReason: string | null;
}

/** Validates untrusted inline SVG markup via `lyrel-native` without throwing. */
export function validateProviderSvg(raw: string): { ok: true; sanitized: string } | { ok: false; reason: string } {
  try {
    return { ok: true, sanitized: SvgIcon.sanitize(raw) };
  } catch (err) {
    return { ok: false, reason: err instanceof Error ? err.message : String(err) };
  }
}

/** Props for [`ProviderIcon`]. */
export interface ProviderIconProps {
  /** Built-in Provider or Usage source identifier (e.g. `"claude"`, `"codex"`). */
  provider: string;
  /** Optional untrusted remote or Plugin SVG markup validated by `lyrel-native`. */
  svg?: string;
  /** Density-aware slot size (`"sm"` | `"md"` | `"lg"`). Defaults to `"md"`. */
  size?: IconSize;
  /** Semantic color token used to tint built-in and fallback marks. Defaults to `"foreground"`. */
  tone?: IconTone;
  /** Accessible name when the icon conveys standalone meaning. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Invoked when untrusted `svg` is rejected by `lyrel-native` and falls back to `generic`. */
  onFallback?: (event: { reason: string }) => void;
}

/**
 * Renders a built-in static SVG mark for core Providers and Usage sources, or
 * validates/sanitizes untrusted remote/Plugin SVG markup through `lyrel-native`
 * (`SvgIcon.sanitize`), safely falling back to `generic` when rejected.
 */
export function ProviderIcon(props: ProviderIconProps): JSX.Element {
  const px = () => currentDensity().icons[props.size ?? "md"];

  const customResult = computed<SanitizedCustomSvg>(() => {
    const raw = props.svg;
    if (raw === undefined) {
      return { uri: null, fallbackReason: null };
    }
    const result = validateProviderSvg(raw);
    if (result.ok) {
      return {
        uri: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(result.sanitized)}`,
        fallbackReason: null,
      };
    }
    return { uri: null, fallbackReason: result.reason };
  });

  effect(() => {
    const reason = customResult().fallbackReason;
    if (reason !== null) {
      props.onFallback?.({ reason });
    }
  });

  const builtinKey = () =>
    customResult().fallbackReason !== null
      ? "generic"
      : resolveBuiltinProviderIcon(props.provider);

  const label = () => {
    if (props.accessibilityLabel) return props.accessibilityLabel;
    if (customResult().fallbackReason !== null) return `${props.provider} (fallback icon)`;
    return props.provider;
  };

  return (
    <View
      testID={props.testID}
      accessibilityLabel={label()}
      accessibilityDescription={
        customResult().fallbackReason !== null
          ? `fallback:${customResult().fallbackReason}`
          : customResult().uri !== null
            ? "custom-svg"
            : `builtin:${builtinKey()}`
      }
      role="image"
      class="shrink-0 items-center justify-center"
      style={{ width: px(), height: px() }}
    >
      {customResult().uri !== null ? (
        <Image
          src={customResult().uri!}
          style={{ width: px(), height: px(), objectFit: "contain" }}
        />
      ) : (
        <Image
          src={PROVIDER_ICON_ASSETS[builtinKey()]}
          style={{
            width: px(),
            height: px(),
            objectFit: "contain",
            tintColor: token(customResult().fallbackReason !== null ? "muted-foreground" : (props.tone ?? "foreground")),
          }}
        />
      )}
    </View>
  );
}
