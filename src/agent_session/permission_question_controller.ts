import { signal } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import type {
  PermissionRequestDto,
  QuestionAnswerDto,
} from "../timeline/PermissionApprovalCard";

export interface PermissionQuestionControllerOptions {
  getAgentId: () => string;
  getApi: () => HostApi | null;
  setStatusBanner: (msg: string | null) => void;
}

/**
 * Owns pending permission approval & multi-step question cards pinned outside
 * recycled `List` rows so in-progress step drafts are never recycled away.
 */
export function createPermissionQuestionController(
  opts: PermissionQuestionControllerOptions,
) {
  const pendingPermissions = signal<PermissionRequestDto[]>([]);
  const permissionBusy = signal(false);

  const handlePermissionOption = async (
    permissionId: string,
    optionId: string,
  ): Promise<void> => {
    const api = opts.getApi();
    if (!api || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      const req = pendingPermissions().find((p) => p.permissionId === permissionId);
      const opt = req?.options.find((o) => o.optionId === optionId);
      const kindLower = (opt?.kind ?? "").toLowerCase();
      const idLower = optionId.toLowerCase();
      const isDeny =
        kindLower.startsWith("reject") ||
        kindLower.startsWith("deny") ||
        idLower.startsWith("reject") ||
        idLower.startsWith("deny") ||
        idLower === "cancel";
      await api.replyPermission(opts.getAgentId(), permissionId, {
        optionId,
        selectedActionId: optionId,
        behavior: isDeny ? "deny" : "allow",
        cancelled: isDeny,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
      opts.setStatusBanner(t("timelineActions.permissionResolved"));
    } catch (err) {
      opts.setStatusBanner(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const handlePermissionCancel = async (permissionId: string): Promise<void> => {
    const api = opts.getApi();
    if (!api || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      await api.replyPermission(opts.getAgentId(), permissionId, {
        cancelled: true,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
    } catch (err) {
      opts.setStatusBanner(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const handleQuestionSubmit = async (
    permissionId: string,
    answers: QuestionAnswerDto[],
  ): Promise<void> => {
    const api = opts.getApi();
    if (!api || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      await api.replyQuestion(opts.getAgentId(), permissionId, {
        cancelled: false,
        answers,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
      opts.setStatusBanner(t("timelineActions.permissionResolved"));
    } catch (err) {
      opts.setStatusBanner(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const handleQuestionCancelAll = async (permissionId: string): Promise<void> => {
    const api = opts.getApi();
    if (!api || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      await api.replyQuestion(opts.getAgentId(), permissionId, {
        cancelled: true,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
    } catch (err) {
      opts.setStatusBanner(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const enqueueRequest = (req: PermissionRequestDto): void => {
    pendingPermissions.update((prev) => {
      if (prev.some((p) => p.permissionId === req.permissionId)) return prev;
      return [...prev, req];
    });
  };

  const resolveRequest = (permissionId: string, autoDeniedForSteer?: boolean): void => {
    pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
    if (autoDeniedForSteer) {
      opts.setStatusBanner(t("composerTracks.steerAutoDeniedNotice"));
    }
  };

  const clearAll = (): void => {
    pendingPermissions.set([]);
  };

  return {
    pendingPermissions,
    permissionBusy,
    handlePermissionOption,
    handlePermissionCancel,
    handleQuestionSubmit,
    handleQuestionCancelAll,
    enqueueRequest,
    resolveRequest,
    clearAll,
  };
}
