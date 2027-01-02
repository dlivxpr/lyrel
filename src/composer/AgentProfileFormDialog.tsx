import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  Dialog,
  Field,
  IconButton,
  Input,
  Select,
  Separator,
  Surface,
} from "../ui";
import {
  resolveAvailableModes,
  resolveAvailableModels,
  resolveAvailableThinkingOptions,
  switchModel,
  switchProvider,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import {
  agentProfileStore,
  applyProfileOneShot,
  type AgentProfile,
} from "./profiles";

/** Formats a thinking option identifier into a readable display label. */
export function formatThinkingOptionLabel(raw: string): string {
  const lower = raw.trim().toLowerCase();
  if (
    lower === "xhigh" ||
    lower === "extrahigh" ||
    lower === "extra_high" ||
    lower === "extra-high"
  ) {
    return "Extra high";
  }
  if (!raw.trim()) return "";
  const spaced = raw.replace(/[_-]+/g, " ").trim();
  return spaced.charAt(0).toUpperCase() + spaced.slice(1);
}

export interface AgentProfileFormDialogProps {
  open: boolean;
  catalogs: readonly ProviderCatalogSnapshot[];
  currentSelection: DraftOptionSelection;
  onOpenChange: (open: boolean) => void;
  onApplySelection: (next: DraftOptionSelection) => void;
  onNotice?: (message: string) => void;
}

/**
 * Reusable **Agent profile** CRUD & one-shot unbound apply dialog.
 * Uses `Dialog` + `Field` + `Input` (never `AlertDialog` input).
 */
export function AgentProfileFormDialog(
  props: AgentProfileFormDialogProps,
): JSX.Element {
  const profilesList = signal<AgentProfile[]>(agentProfileStore.list());
  const editingProfileId = signal<string | null>(null);
  const profileFormOpen = signal(false);
  const profileNameDraft = signal("");
  const profileDescDraft = signal("");
  const profileSelDraft = signal<DraftOptionSelection>(props.currentSelection);
  const profileError = signal<string | null>(null);
  let popOverlay: (() => void) | null = null;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  const closeDialog = () => {
    detachOverlay();
    profileFormOpen.set(false);
    profileError.set(null);
    props.onOpenChange(false);
  };

  cleanup(() => detachOverlay());

  effect(() => {
    const isOpen = props.open;
    if (isOpen) {
      queueMicrotask(() => {
        if (!props.open) return;
        void agentProfileStore.hydrateFromStorage().then(() => {
          profilesList.set(agentProfileStore.list());
        });
        profileFormOpen.set(false);
        profileError.set(null);
        if (!popOverlay) {
          popOverlay = commandBus.pushOverlay({
            id: "agent-profiles-dialog",
            dismiss: closeDialog,
          });
        }
      });
    } else {
      queueMicrotask(() => {
        if (!props.open) detachOverlay();
      });
    }
  });

  const syncProfiles = () => {
    profilesList.set(agentProfileStore.list());
    void agentProfileStore.persistToStorage();
  };

  const startCreateProfile = () => {
    editingProfileId.set(null);
    profileNameDraft.set("");
    profileDescDraft.set("");
    const sel = props.currentSelection;
    profileSelDraft.set({ ...sel, options: { ...sel.options } });
    profileError.set(null);
    profileFormOpen.set(true);
  };

  const startEditProfile = (profile: AgentProfile) => {
    editingProfileId.set(profile.id);
    profileNameDraft.set(profile.name);
    profileDescDraft.set(profile.description ?? "");
    profileSelDraft.set({
      provider: profile.provider,
      model: profile.model,
      mode: profile.mode,
      thinking: profile.thinking,
      options: { ...(profile.options ?? {}) },
    });
    profileError.set(null);
    profileFormOpen.set(true);
  };

  const saveProfile = () => {
    const name = profileNameDraft().trim();
    if (!name) {
      profileError.set(t("composerControls.profilesNameRequired"));
      return;
    }
    const sel = profileSelDraft();
    const editId = editingProfileId();
    if (editId) {
      agentProfileStore.update(editId, {
        name,
        description: profileDescDraft().trim() || undefined,
        provider: sel.provider,
        model: sel.model,
        mode: sel.mode,
        thinking: sel.thinking,
        options: sel.options,
      });
    } else {
      agentProfileStore.create({
        name,
        description: profileDescDraft().trim() || undefined,
        provider: sel.provider,
        model: sel.model,
        mode: sel.mode,
        thinking: sel.thinking,
        options: sel.options,
      });
    }
    syncProfiles();
    profileFormOpen.set(false);
    editingProfileId.set(null);
    profileError.set(null);
  };

  const deleteProfile = (id: string) => {
    agentProfileStore.remove(id);
    syncProfiles();
  };

  const applyProfile = (profile: AgentProfile) => {
    const copied = applyProfileOneShot(profile, props.catalogs);
    // One-shot copy — immediately unbound, NO profileId stored anywhere.
    props.onApplySelection(copied);
    closeDialog();
    props.onNotice?.(t("composerControls.profilesAppliedNotice", { name: profile.name }));
  };

  return (
    <Dialog
      testID="agent-profiles-dialog"
      open={props.open}
      accessibilityLabel={t("composerControls.profilesDialogTitle")}
      onOpenChange={({ open }) => {
        if (!open) {
          closeDialog();
        } else if (!popOverlay) {
          props.onOpenChange(true);
          popOverlay = commandBus.pushOverlay({
            id: "agent-profiles-dialog",
            dismiss: closeDialog,
          });
        }
      }}
    >
      <View class="gap-3 p-4">
        <View class="flex-row items-start justify-between gap-2">
          <View class="min-w-0 flex-1 gap-0.5">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("composerControls.profilesDialogTitle")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("composerControls.profilesDialogDesc")}
            </Text>
          </View>
          <Button
            testID="profiles-new-btn"
            variant="primary"
            size="sm"
            onPress={startCreateProfile}
          >
            {t("composerControls.profilesCreate")}
          </Button>
        </View>

        {() =>
          profileFormOpen() ? (
            <Surface
              testID="profiles-form"
              variant="muted"
              class="gap-2.5 border border-border p-3"
            >
              <Field
                label={t("composerControls.profilesNameLabel")}
                error={profileError() ?? undefined}
                required
              >
                <Input
                  testID="profiles-name-input"
                  size="sm"
                  value={profileNameDraft()}
                  placeholder={t("composerControls.profilesNamePlaceholder")}
                  accessibilityLabel={t("composerControls.profilesNameLabel")}
                  onChange={({ value }) => {
                    profileNameDraft.set(value);
                    if (profileError()) profileError.set(null);
                  }}
                />
              </Field>
              <Field label={t("composerControls.profilesDescLabel")}>
                <Input
                  testID="profiles-desc-input"
                  size="sm"
                  value={profileDescDraft()}
                  placeholder={t("composerControls.profilesDescPlaceholder")}
                  accessibilityLabel={t("composerControls.profilesDescLabel")}
                  onChange={({ value }) => profileDescDraft.set(value)}
                />
              </Field>
              {() => {
                const pSel = profileSelDraft();
                const cats = props.catalogs;
                if (cats.length === 0) {
                  return (
                    <View class="flex-row items-center gap-1.5">
                      <Badge variant="outline" size="sm">
                        {pSel.provider || "—"}
                      </Badge>
                      {pSel.model ? (
                        <Badge variant="outline" size="sm">
                          {pSel.model}
                        </Badge>
                      ) : null}
                      {pSel.thinking ? (
                        <Badge variant="outline" size="sm">
                          {pSel.thinking}
                        </Badge>
                      ) : null}
                    </View>
                  );
                }
                const pModels = resolveAvailableModels(cats, pSel.provider);
                const pModes = resolveAvailableModes(cats, pSel.provider);
                const pThinking = resolveAvailableThinkingOptions(
                  cats,
                  pSel.provider,
                  pSel.model,
                );
                return (
                  <View class="flex-row flex-wrap items-center gap-1.5">
                    <Select
                      testID="profiles-provider-select"
                      size="sm"
                      presentation="auto"
                      value={pSel.provider || null}
                      placeholder={t("composerControls.controlsProvider")}
                      accessibilityLabel={t("composerControls.controlsProvider")}
                      items={cats.map((c) => ({
                        value: c.provider,
                        title: c.displayName ?? c.provider,
                      }))}
                      onChange={({ value }) => {
                        if (!value) return;
                        profileSelDraft.set(switchProvider(cats, pSel, value));
                      }}
                    />
                    {pModels.length > 0 ? (
                      <Select
                        testID="profiles-model-select"
                        size="sm"
                        presentation="auto"
                        value={pSel.model}
                        placeholder={t("composerControls.controlsModel")}
                        accessibilityLabel={t("composerControls.controlsModel")}
                        items={pModels.map((m) => ({ value: m.id, title: m.label }))}
                        onChange={({ value }) => {
                          profileSelDraft.set(switchModel(cats, pSel, value));
                        }}
                      />
                    ) : null}
                    {pModes.length > 0 ? (
                      <Select
                        testID="profiles-mode-select"
                        size="sm"
                        presentation="auto"
                        value={pSel.mode}
                        placeholder={t("composerControls.controlsMode")}
                        accessibilityLabel={t("composerControls.controlsMode")}
                        items={pModes.map((m) => ({ value: m.id, title: m.label }))}
                        onChange={({ value }) =>
                          profileSelDraft.set({ ...pSel, mode: value })
                        }
                      />
                    ) : null}
                    {pThinking.length > 0 ? (
                      <Select
                        testID="profiles-thinking-select"
                        size="sm"
                        presentation="auto"
                        value={pSel.thinking}
                        placeholder={t("composerControls.controlsThinking")}
                        accessibilityLabel={t("composerControls.controlsThinking")}
                        items={pThinking.map((opt) => ({
                          value: opt.id,
                          title: formatThinkingOptionLabel(opt.label || opt.id),
                        }))}
                        onChange={({ value }) =>
                          profileSelDraft.set({ ...pSel, thinking: value })
                        }
                      />
                    ) : null}
                  </View>
                );
              }}
              <View class="flex-row justify-end gap-2">
                <Button
                  testID="profiles-cancel-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    profileFormOpen.set(false);
                    profileError.set(null);
                  }}
                >
                  {t("composerControls.profilesCancel")}
                </Button>
                <Button
                  testID="profiles-save-btn"
                  variant="primary"
                  size="sm"
                  onPress={saveProfile}
                >
                  {t("composerControls.profilesSave")}
                </Button>
              </View>
            </Surface>
          ) : null
        }

        <Separator />

        <Scroll class="max-h-60">
          <View class="gap-2">
            {() => {
              const items = profilesList();
              if (items.length === 0) {
                return (
                  <Text
                    testID="profiles-empty"
                    class="py-4 text-center text-xs text-muted-foreground"
                  >
                    {t("composerControls.profilesEmpty")}
                  </Text>
                );
              }
              return items.map((prof) => (
                <Surface
                  testID={`profile-row-${prof.id}`}
                  variant="card"
                  class="flex-row items-center justify-between gap-2 border border-border p-2.5"
                >
                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text class="text-xs font-semibold text-foreground">
                      {prof.name}
                    </Text>
                    <Text class="text-xs text-muted-foreground">
                      {[prof.provider, prof.model, prof.mode, prof.thinking]
                        .filter(Boolean)
                        .join(" · ")}
                    </Text>
                    {prof.description ? (
                      <Text class="text-xs text-muted-foreground">
                        {prof.description}
                      </Text>
                    ) : null}
                  </View>
                  <View class="flex-row items-center gap-1">
                    <Button
                      testID={`profile-apply-${prof.id}`}
                      variant="primary"
                      size="sm"
                      onPress={() => applyProfile(prof)}
                    >
                      {t("composerControls.profilesApply")}
                    </Button>
                    <IconButton
                      testID={`profile-edit-${prof.id}`}
                      icon="settings"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={`${t("composerControls.profilesEdit")} ${prof.name}`}
                      onPress={() => startEditProfile(prof)}
                    />
                    <IconButton
                      testID={`profile-delete-${prof.id}`}
                      icon="trash"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={`${t("composerControls.profilesDelete")} ${prof.name}`}
                      onPress={() => deleteProfile(prof.id)}
                    />
                  </View>
                </Surface>
              ));
            }}
          </View>
        </Scroll>

        <View class="flex-row justify-end">
          <Button
            testID="profiles-close-btn"
            variant="outline"
            size="sm"
            onPress={closeDialog}
          >
            {t("composerControls.profilesClose")}
          </Button>
        </View>
      </View>
    </Dialog>
  );
}
