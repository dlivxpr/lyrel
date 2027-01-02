import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { PluginDirectoryInspectionDto } from "lyrel-native";
import {
  Badge,
  Button,
  Field,
  Input,
  Separator,
  StatusPill,
  Surface,
  TextView,
} from "../../ui";
import { sanitizeOverviewMarkdown } from "./markdown_sanitize";

export interface LocalGitInstallSectionProps {
  testBase: string;
  btnSize: "sm" | "md";
  permissionDenied: boolean;
  // Local directory state
  dirPath: string;
  dirPathError: string | null;
  dirInspectBusy: boolean;
  dirInstallBusy: boolean;
  dirInspection: PluginDirectoryInspectionDto | null;
  dirStatus: { tone: "success" | "destructive"; text: string } | null;
  onDirPathChange: (value: string) => void;
  onDirQuickfill: (path: string) => void;
  onInspectDirectory: () => void;
  onInstallDirectory: () => void;
  // Managed Git state
  gitSource: string;
  gitSubdir: string;
  gitRef: string;
  gitSourceError: string | null;
  gitSubdirError: string | null;
  gitRefError: string | null;
  gitInstallBusy: boolean;
  gitStatus: { tone: "success" | "destructive"; text: string } | null;
  onGitSourceChange: (value: string) => void;
  onGitSubdirChange: (value: string) => void;
  onGitRefChange: (value: string) => void;
  onInstallGit: () => void;
}

export function LocalGitInstallSection(props: LocalGitInstallSectionProps): JSX.Element {
  return (
    <>
      {/* Local Directory Inspect -> Install */}
      <View class="gap-2.5">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {t("plugins.settings.dirInstallHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-1.5">
          {[
            { id: "host-monitor", path: "plugin-examples/host-monitor" },
            { id: "git-status", path: "plugin-examples/git-status" },
          ].map((example) => (
            <Button
              testID={`${props.testBase}-dir-quickfill-${example.id}`}
              variant="outline"
              size="sm"
              disabled={props.dirInspectBusy || props.dirInstallBusy || props.permissionDenied}
              onPress={() => props.onDirQuickfill(example.path)}
            >
              {example.path}
            </Button>
          ))}
        </View>
        <View class="flex-row flex-wrap items-end gap-2">
          <View class="min-w-60 flex-1">
            <Field
              label={t("plugins.settings.dirPathLabel")}
              error={props.dirPathError ?? undefined}
              loading={props.dirInspectBusy || props.dirInstallBusy}
            >
              <Input
                testID={`${props.testBase}-dir-path-input`}
                size={props.btnSize}
                value={props.dirPath}
                placeholder={t("plugins.settings.dirPathPlaceholder")}
                onChange={({ value }) => props.onDirPathChange(value)}
              />
            </Field>
          </View>
          <Button
            testID={`${props.testBase}-dir-inspect-btn`}
            variant="outline"
            size={props.btnSize}
            loading={props.dirInspectBusy}
            disabled={props.dirInspectBusy || props.dirInstallBusy || props.permissionDenied}
            onPress={() => props.onInspectDirectory()}
          >
            {t("plugins.settings.dirInspectAction")}
          </Button>
          <Button
            testID={`${props.testBase}-dir-install-btn`}
            variant="primary"
            size={props.btnSize}
            loading={props.dirInstallBusy}
            disabled={props.dirInstallBusy || props.dirInspectBusy || props.permissionDenied}
            onPress={() => props.onInstallDirectory()}
          >
            {t("plugins.settings.dirInstallAction")}
          </Button>
        </View>

        {() => {
          const info = props.dirInspection;
          if (!info) return null;
          const safeOverview = sanitizeOverviewMarkdown(info.overviewMarkdown);
          return (
            <Surface
              testID={`${props.testBase}-dir-inspection-card`}
              variant="muted"
              bordered
              radius="md"
              class="gap-2 p-3"
            >
              <Text class="text-xs font-semibold text-foreground">
                {t("plugins.settings.dirInspectTitle")}
              </Text>
              <Text class="text-xs text-foreground tabular-nums">
                {t("plugins.settings.dirInspectMeta", {
                  id: info.id,
                  version: info.version,
                  lyrel: info.lyrel,
                })}
              </Text>
              <Text class="font-mono text-xs text-muted-foreground">
                {t("plugins.settings.dirInspectServer", { server: info.server })}
              </Text>
              <View class="flex-row flex-wrap gap-1.5">
                {info.hasClient ? (
                  <Badge variant="info" size="sm">
                    {t("plugins.settings.dirInspectClientFlag")}
                  </Badge>
                ) : null}
                {info.hasBuild ? (
                  <Badge variant="outline" size="sm">
                    {t("plugins.settings.dirInspectBuildFlag")}
                  </Badge>
                ) : null}
              </View>
              {info.permissions && info.permissions.length > 0 ? (
                <Text class="text-xs text-muted-foreground">
                  {t("plugins.settings.dirInspectPermissions", {
                    permissions: info.permissions.join(", "),
                  })}
                </Text>
              ) : null}
              {info.warnings.length > 0 ? (
                <Text class="text-xs text-warning">
                  {t("plugins.settings.dirInspectWarnings", {
                    warnings: info.warnings.join("; "),
                  })}
                </Text>
              ) : null}
              {safeOverview ? <TextView markdown={safeOverview} links="report" /> : null}
            </Surface>
          );
        }}

        {() =>
          props.dirStatus ? (
            <StatusPill
              testID={`${props.testBase}-dir-status`}
              size="sm"
              tone={props.dirStatus.tone}
              dot
            >
              {props.dirStatus.text}
            </StatusPill>
          ) : null
        }
      </View>

      <Separator />

      {/* Managed Git (:subdir / --ref) Install */}
      <View class="gap-2.5">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {t("plugins.settings.gitInstallHeading")}
        </Text>
        <View class="gap-2">
          <Field
            label={t("plugins.settings.gitSourceLabel")}
            error={props.gitSourceError ?? undefined}
            loading={props.gitInstallBusy}
          >
            <Input
              testID={`${props.testBase}-git-source-input`}
              size={props.btnSize}
              value={props.gitSource}
              placeholder={t("plugins.settings.gitSourcePlaceholder")}
              onChange={({ value }) => props.onGitSourceChange(value)}
            />
          </Field>
          <View class="flex-row flex-wrap items-end gap-2">
            <View class="min-w-44 flex-1">
              <Field
                label={t("plugins.settings.gitSubdirLabel")}
                error={props.gitSubdirError ?? undefined}
              >
                <Input
                  testID={`${props.testBase}-git-subdir-input`}
                  size={props.btnSize}
                  value={props.gitSubdir}
                  placeholder={t("plugins.settings.gitSubdirPlaceholder")}
                  onChange={({ value }) => props.onGitSubdirChange(value)}
                />
              </Field>
            </View>
            <View class="min-w-40 flex-1">
              <Field
                label={t("plugins.settings.gitRefLabel")}
                error={props.gitRefError ?? undefined}
              >
                <Input
                  testID={`${props.testBase}-git-ref-input`}
                  size={props.btnSize}
                  value={props.gitRef}
                  placeholder={t("plugins.settings.gitRefPlaceholder")}
                  onChange={({ value }) => props.onGitRefChange(value)}
                />
              </Field>
            </View>
            <Button
              testID={`${props.testBase}-git-install-btn`}
              variant="primary"
              size={props.btnSize}
              loading={props.gitInstallBusy}
              disabled={props.gitInstallBusy || props.permissionDenied}
              onPress={() => props.onInstallGit()}
            >
              {t("plugins.settings.gitInstallAction")}
            </Button>
          </View>
        </View>
        {() =>
          props.gitStatus ? (
            <StatusPill
              testID={`${props.testBase}-git-status`}
              size="sm"
              tone={props.gitStatus.tone}
              dot
            >
              {props.gitStatus.text}
            </StatusPill>
          ) : null
        }
      </View>
    </>
  );
}
