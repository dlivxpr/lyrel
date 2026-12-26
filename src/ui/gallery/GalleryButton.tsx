import type { JSX } from "nsh";
import { Button } from "../controls/Button";

export interface GalleryButtonProps {
  testID?: string;
  label: string;
  selected?: boolean;
  disabled?: boolean;
  reducedMotion?: boolean;
  accessibilityLabel?: string;
  onPress: () => void;
}

/** Minimal gallery shell button delegating directly to `src/ui/` [`Button`]. */
export function GalleryButton(props: GalleryButtonProps): JSX.Element {
  return (
    <Button
      testID={props.testID}
      variant="secondary"
      size="md"
      selected={props.selected}
      disabled={props.disabled}
      reducedMotion={props.reducedMotion}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      onPress={props.onPress}
    >
      {props.label}
    </Button>
  );
}
