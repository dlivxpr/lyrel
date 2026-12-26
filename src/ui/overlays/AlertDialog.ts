import {
  AlertDialog as BaseAlertDialog,
  type AlertDialogAction,
  type AlertDialogInput,
  type AlertDialogOptions,
  type AlertDialogPresentation,
  type AlertDialogResult,
  type AlertDialogRole,
} from "nsh/base";

export type {
  AlertDialogAction,
  AlertDialogInput,
  AlertDialogOptions,
  AlertDialogPresentation,
  AlertDialogResult,
  AlertDialogRole,
};

/**
 * Typed Lyrel wrapper around the imperative `nsh/base` `AlertDialog` module.
 * Always use `AlertDialog.show(options)` rather than inventing a custom JSX alert overlay.
 */
export const AlertDialog = {
  /**
   * Displays a native alert dialog or mobile action sheet and resolves with
   * `{ action, value }` (`action` is the chosen action's `id`, or `null` when
   * dismissed without choosing; `value` holds optional `input` text).
   */
  show(options: AlertDialogOptions): Promise<AlertDialogResult> {
    return BaseAlertDialog.show(options);
  },
} as const;
