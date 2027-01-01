export {
  ChangesSidePane,
  type ChangesCompareScope,
  type ChangesSidePaneProps,
} from "./ChangesSidePane";
export {
  buildChangedFilesTree,
  changedFilesTreeToEntries,
  collectChangedDirIds,
  compressSingleChildChains,
  flattenChangedFilesTree,
  indexChangedFilesTree,
  resolvePrimaryChangeGroup,
  type ChangedFileNodeInput,
  type ChangedFilesTreeDirNode,
  type ChangedFilesTreeFileNode,
  type ChangedFilesTreeFileRow,
  type ChangedFilesTreeFolderRow,
  type ChangedFilesTreeNode,
  type ChangedFilesTreeRow,
} from "./changed_files_tree";
export {
  DiffFallbackCard,
  type DiffFallbackCardProps,
  type DiffFallbackReason,
} from "./DiffFallbackCard";
export {
  DiffOverviewRuler,
  type DiffOverviewRulerProps,
} from "./DiffOverviewRuler";
export {
  DiffReviewPanel,
  type DiffReviewPanelProps,
  type LoadedDiffEntryResult,
} from "./DiffReviewPanel";
export {
  classifyDiffEntry,
  computeSnapshotTotals,
  detectLanguageFromPath,
  diffFileBodyToDecorations,
  diffFileBodyToUnifiedPatch,
  diffSnapshotToDecorations,
  diffSnapshotToUnifiedPatch,
  mapHighlightStyleToEditorToken,
  normalizeDiffPath,
  type DiffEntryDisplayState,
  type DiffProjectionOptions,
  type DiffSnapshotTotals,
} from "./diff_projection";
export {
  buildReviewDraftAttachment,
  ensureReviewAnnotationExtension,
  formatReviewDraftsMarkdown,
  packageReviewDraftsToComposer,
  REVIEW_ATTACHMENT_KIND,
  type PackagedReviewBundle,
  type PackageReviewDraftsOptions,
} from "./review_handoff";
