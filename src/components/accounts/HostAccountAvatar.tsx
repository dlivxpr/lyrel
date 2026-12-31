import { colorScheme, Text, View, type JSX } from "nsh";
import {
  Avatar,
  deriveIdentityColorId,
  identityForeground,
  identityTint,
  type AvatarSize,
} from "../../ui";

export interface HostAccountAvatarProps {
  /** Host ID or server ID owning the account. */
  readonly hostId: string;
  /** Account identifier used for deterministic fallback color. */
  readonly accountId: string;
  /** Display name used for initials and accessible label. */
  readonly label: string;
  /** Optional custom avatar revision token. */
  readonly avatarRevision?: string | null;
  /** Optional image URI / data URI for custom avatar image. */
  readonly imageUri?: string | null;
  /** Avatar size (`"sm"` = 24pt, `"md"` = 32pt, `"lg"` = 44pt). Defaults to `"md"`. */
  readonly size?: AvatarSize;
  readonly testID?: string;
}

export function accountInitials(label: string): string {
  const words = label.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return "?";
  if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
  return `${words[0][0]}${words[words.length - 1][0]}`.toUpperCase();
}

/**
 * Displays a Host account's avatar with deterministic identity-colored initials
 * fallback when no custom avatar URI is loaded. Cleanly exported for Slice 2 and Slice 8.
 */
export function HostAccountAvatar(props: HostAccountAvatarProps): JSX.Element {
  const size = () => props.size ?? "md";
  const colorId = () => deriveIdentityColorId(`${props.hostId}:${props.accountId}`);
  const textSize = () => (size() === "sm" ? "text-[10px]" : size() === "lg" ? "text-sm" : "text-xs");

  return (
    <Avatar
      testID={props.testID}
      src={props.imageUri ?? null}
      name={props.label}
      accessibilityLabel={props.label}
      size={size()}
      fallback={
        <View
          class="h-full w-full items-center justify-center rounded-full"
          style={{ backgroundColor: identityTint(colorId(), colorScheme()) }}
        >
          <Text
            class={`font-semibold ${textSize()}`}
            style={{ color: identityForeground(colorId(), colorScheme()) }}
          >
            {accountInitials(props.label)}
          </Text>
        </View>
      }
    />
  );
}
