import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { BrowserProfileDto } from "lyrel-native";
import {
  Badge,
  Button,
  Field,
  Icon,
  IconButton,
  IDENTITY_COLOR_IDS,
  identityColor,
  identityColorLabel,
  identityTint,
  Input,
  Popover,
  Separator,
  type IconTone,
  type IdentityColorId,
} from "../ui";
import { getBrowserProfileColor, getBrowserProfileDisplayLabel } from "./store";

function identityIconTone(colorId: IdentityColorId): IconTone {
  return `identity-${colorId}` as IconTone;
}

function ProfileIdentityBadge(props: {
  color: IdentityColorId | null;
  size?: "sm" | "md";
}): JSX.Element {
  const dimClass = props.size === "md" ? "size-6 rounded-md" : "size-5 rounded-md";
  return (
    <View
      class={`${dimClass} shrink-0 items-center justify-center ${props.color ? "" : "bg-surface-2"}`}
      style={props.color ? { backgroundColor: identityTint(props.color) } : undefined}
    >
      <Icon
        name="user-round"
        size="xs"
        tone={props.color ? identityIconTone(props.color) : "muted-foreground"}
      />
    </View>
  );
}

export interface BrowserProfilePopoverProps {
  open: boolean;
  routeKey: string;
  profiles: readonly BrowserProfileDto[];
  activeProfileId: string;
  activeProfileLabel: string;
  activeProfileColor: IdentityColorId | null;
  newProfileDraft: string;
  newProfileColor: IdentityColorId;
  profileError: string | null;
  onOpenChange: (open: boolean) => void;
  onSelectProfile: (profileId: string) => void;
  onNewProfileDraftChange: (value: string) => void;
  onNewProfileColorChange: (color: IdentityColorId) => void;
  onCreateProfile: () => void;
}

export function BrowserProfilePopover(props: BrowserProfilePopoverProps): JSX.Element {
  return (
    <Popover
      open={props.open}
      placement="bottom"
      align="end"
      offset={4}
      onOpenChange={({ open }) => props.onOpenChange(open)}
      trigger={
        <Button
          testID="browser-profile-trigger"
          variant="outline"
          size="sm"
          hasPopup
          expanded={props.open}
          accessibilityLabel={t("browser.profile.switcherLabel", {
            name: props.activeProfileLabel,
          })}
        >
          <View class="flex-row items-center gap-1.5">
            {() => <ProfileIdentityBadge color={props.activeProfileColor} size="sm" />}
            <Text class="max-w-24 truncate text-xs font-medium text-foreground">
              {props.activeProfileLabel}
            </Text>
            <Icon name="chevron-down" size="xs" tone="muted-foreground" />
          </View>
        </Button>
      }
    >
      <View testID="browser-profile-popover-content" class="w-72 gap-2.5">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {t("browser.profile.heading")}
        </Text>

        <View class="gap-1">
          {() =>
            props.profiles.map((profile) => {
              const selected = profile.id === props.activeProfileId;
              const label = getBrowserProfileDisplayLabel(
                props.routeKey,
                profile,
                t("browser.profile.defaultLabel"),
              );
              const color = profile.isDefault
                ? null
                : getBrowserProfileColor(props.routeKey, profile.id);
              return (
                <Button
                  testID={`browser-profile-option-${profile.id}`}
                  variant="ghost"
                  size="sm"
                  selected={selected}
                  onPress={() => props.onSelectProfile(profile.id)}
                  class="w-full justify-between rounded-md px-2"
                >
                  <View class="w-full flex-row items-center justify-between gap-2">
                    <View class="min-w-0 flex-1 flex-row items-center gap-2">
                      <ProfileIdentityBadge color={color} size="sm" />
                      <Text class="min-w-0 truncate text-xs font-medium text-foreground">
                        {label}
                      </Text>
                      {profile.isDefault ? (
                        <Badge size="sm" variant="secondary">
                          {t("browser.settings.defaultBadge")}
                        </Badge>
                      ) : null}
                    </View>
                    {selected ? <Icon name="check" size="sm" tone="primary" /> : null}
                  </View>
                </Button>
              );
            })
          }
        </View>

        <Separator />

        <Field
          label={t("browser.profile.createPlaceholder")}
          description={t("browser.profile.idHint")}
          error={props.profileError ?? undefined}
        >
          <View class="gap-2">
            <View class="flex-row items-center gap-1.5">
              <View class="min-w-0 flex-1">
                <Input
                  testID="browser-profile-create-input"
                  size="sm"
                  value={props.newProfileDraft}
                  placeholder={t("browser.profile.createPlaceholder")}
                  onChange={({ value }) => props.onNewProfileDraftChange(value)}
                  onSubmit={() => props.onCreateProfile()}
                />
              </View>
              <IconButton
                testID="browser-profile-create-btn"
                icon="plus"
                size="sm"
                variant="primary"
                accessibilityLabel={t("browser.profile.createAction")}
                disabled={!props.newProfileDraft.trim()}
                onPress={() => props.onCreateProfile()}
              />
            </View>

            <View testID="browser-profile-color-swatches" class="flex-row flex-wrap items-center gap-1.5">
              {IDENTITY_COLOR_IDS.map((colorId) => {
                const isPicked = () => props.newProfileColor === colorId;
                return (
                  <Button
                    testID={`browser-profile-color-${colorId}`}
                    variant="ghost"
                    size="sm"
                    accessibilityLabel={identityColorLabel(colorId)}
                    accessibilityState={{ selected: isPicked() }}
                    class="size-6 min-h-0 rounded-full p-0"
                    onPress={() => props.onNewProfileColorChange(colorId)}
                  >
                    <View
                      class={`size-4 items-center justify-center rounded-full ${isPicked() ? "ring-2 ring-ring" : ""}`}
                      style={{ backgroundColor: identityColor(colorId) }}
                    >
                      {() =>
                        isPicked() ? (
                          <Icon name="check" size="xs" tone="primary-foreground" />
                        ) : null
                      }
                    </View>
                  </Button>
                );
              })}
            </View>
          </View>
        </Field>
      </View>
    </Popover>
  );
}
