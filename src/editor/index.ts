export { BranchSwitcher, type BranchSwitcherProps } from "./BranchSwitcher";
export {
  openWithDefaultApplication,
  projectExternalTargets,
  readExternalTargetProjection,
  resolvePreferredExternalTarget,
  revealWithDefaultFileManager,
  type ExternalTarget,
  type ExternalTargetKind,
  type ExternalTargetPlatform,
  type ExternalTargetProjection,
} from "./external_targets";
export { EditorPanel, type EditorPanelProps } from "./EditorPanel";
export {
  buildImageDataUri,
  buildMergeConflictAttachment,
  detectEditorLanguage,
  detectPreviewRoute,
  fileBasename,
  fileExtension,
  findMergeConflicts,
  formatByteSize,
  isImageFilePath,
  isPlatformUnavailableError,
  isStaleWriteConflictError,
  joinAbsPath,
  type MergeConflictBlock,
  type PreviewRouteKind,
} from "./file_routing";
export {
  EMPTY_CHECKOUT_STATUS,
  parseBranchSuggestions,
  parseCheckoutCommitResult,
  parseCheckoutStatus,
  parseStashList,
  parseStashPopResult,
  type BranchSuggestionsSummary,
  type CheckoutStatusSummary,
  type CommitResultSummary,
  type StashEntrySummary,
  type StashPopSummary,
} from "./git_utils";
