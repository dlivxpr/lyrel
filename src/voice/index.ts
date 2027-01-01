export { AudioLevelMeter, type AudioLevelMeterProps } from "./AudioLevelMeter";
export { DictationControl, type DictationControlProps } from "./DictationControl";
export {
  buildTranscriptionPrompt,
  createDictationController,
  createHostApiDictationAdapter,
  formatElapsedMs,
  isPermissionDeniedError,
  parseDictationSpeechEvent,
  type DictationAdapter,
  type DictationController,
  type DictationControllerOptions,
  type DictationErrorInfo,
  type DictationMode,
  type DictationPhase,
  type DictationPromptContext,
  type DictationStreamEvent,
} from "./dictationStore";
export {
  DesktopRealtimeVoiceHost,
  RealtimeVoiceOverlay,
  RealtimeVoicePanel,
  type DesktopRealtimeVoiceHostProps,
  type RealtimeVoiceOverlayProps,
  type RealtimeVoicePanelProps,
} from "./RealtimeVoicePanel";
export {
  acquireOutputMute,
  getMuteAudioWhileDictatingPref,
  hydrateMuteAudioWhileDictatingPref,
  isAppAudioOutputMuted,
  MUTE_AUDIO_WHILE_DICTATING_KEY,
  releaseOutputMute,
  resetOutputMuteForTest,
  setMuteAudioWhileDictatingPref,
  subscribeOutputMute,
} from "./outputMute";
export {
  buildThinkingCueWav,
  disposeThinkingCue,
  playThinkingCue,
  type ThinkingCueOptions,
} from "./thinkingCue";
export {
  SpeechProviderSheet,
  type ModelActionError,
  type SpeechProviderId,
  type SpeechProviderSheetProps,
  type SpeechSiteId,
} from "./SpeechProviderSheet";
export {
  createHostSpeechSettingsClient,
  formatModelSize,
  isPermissionDeniedError as isSpeechPermissionDeniedError,
  resolveSpeechSettingsSupported,
  safeSpeechErrorText,
  SpeechSettingsSection,
  validateOpenaiBaseUrl,
  type SpeechSettingsClient,
  type SpeechSettingsSectionProps,
} from "./SpeechSettingsSection";
export { VoiceLevelBars, type VoiceLevelBarsProps } from "./VoiceLevelBars";
export {
  createHostApiVoiceAdapter,
  createVoiceSessionStore,
  formatElapsedMmSs,
  isActiveVoiceState,
  voiceSessionStore,
  type OpenVoicePanelOptions,
  type VoiceBargeInReason,
  type VoiceDockMode,
  type VoiceErrorCode,
  type VoiceHostAdapter,
  type VoiceSessionStore,
  type VoiceSessionStoreOptions,
  type VoiceTimelineSyncEntry,
  type VoiceUiState,
} from "./voiceSessionStore";
