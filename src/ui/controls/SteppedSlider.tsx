import { signal, Text, View, type JSX } from "nsh";
import { Slider as BaseSlider, type SliderValue } from "nsh/base";
import { FieldContext } from "./Field";
import { controlTransitionStyle, effectiveReducedMotion } from "./styles";

/** Discrete option entry for [`SteppedSlider`]. */
export interface SteppedSliderOption<T extends string = string> {
  readonly value: T;
  readonly label: string;
  readonly testID?: string;
}

/** Props for Paseo-aligned [`SteppedSlider`] wrapping `nsh/base` `Slider`. */
export interface SteppedSliderProps<T extends string = string> {
  /** Discrete stops along the capsule track. */
  readonly options: readonly SteppedSliderOption<T>[];
  /** Currently selected stop value (`null` falls back to the first stop). */
  readonly value: T | null;
  /** Canonical NSH change event emitted when the selected stop changes. */
  readonly onChange?: (event: { value: T }) => void;
  /** Optional convenience callback matching Paseo's `onValueChange`. */
  readonly onValueChange?: (value: T) => void;
  /** Fires while scrubbing/stepping so a header label can preview the stop before release. */
  readonly onPreviewChange?: (value: T | null) => void;
  /** Disables track, thumb, and keyboard interaction. */
  readonly disabled?: boolean;
  /** Optional reduced-motion override for previews. */
  readonly reducedMotion?: boolean;
  /** Accessible name describing the stepped setting. */
  readonly accessibilityLabel?: string;
  /** Optional stable test identifier. */
  readonly testID?: string;
  /** Optional layout-only classes. */
  readonly class?: string;
}

export function resolveSteppedSliderFraction(index: number, count: number): number {
  if (count <= 1) return 0;
  const clamped = Math.min(Math.max(index, 0), count - 1);
  return clamped / (count - 1);
}

function clampStopIndex(raw: SliderValue, count: number): number {
  if (count <= 1) return 0;
  const num = Array.isArray(raw) ? raw[0] : raw;
  if (!Number.isFinite(num)) return 0;
  return Math.min(Math.max(Math.round(num), 0), count - 1);
}

/**
 * A 28pt capsule slider with discrete stop dots, circular 24pt thumb, and
 * endpoint labels matching `paseo/packages/app/src/components/ui/stepped-slider.tsx`,
 * built natively on `nsh/base` `Slider` for pointer drag, tap, and WAI-ARIA arrow keys.
 */
export function SteppedSlider<T extends string = string>(
  props: SteppedSliderProps<T>,
): JSX.Element {
  const field = FieldContext();
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const describedBy = () => field?.describedBy() ?? null;
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const scrubIndex = signal<number | null>(null);

  const selectedIndex = () => {
    const idx = props.options.findIndex((option) => option.value === props.value);
    return idx >= 0 ? idx : 0;
  };
  const activeIndex = () => scrubIndex() ?? selectedIndex();

  const emitChange = (nextIdx: number) => {
    const option = props.options[nextIdx];
    if (!option || option.value === props.value) return;
    props.onChange?.({ value: option.value });
    props.onValueChange?.(option.value);
  };

  const firstOption = () => props.options[0];
  const lastOption = () => props.options[props.options.length - 1];

  const activeFraction = () => resolveSteppedSliderFraction(activeIndex(), props.options.length);

  return (
    <View
      testID={props.testID ? `${props.testID}-root` : undefined}
      class={`gap-1 ${isDisabled() ? "opacity-50" : ""} ${props.class ?? ""}`}
    >
      <View class="relative h-9 justify-center">
        <View class="pointer-events-none absolute inset-x-0 h-7 overflow-hidden rounded-full bg-surface-3 px-3.5">
          <View class="relative flex-1 justify-center">
            {() =>
              activeIndex() > 0 ? (
                <View
                  class="absolute inset-y-0 left-0"
                  style={{ width: `${activeFraction() * 100}%` }}
                >
                  <View
                    class="absolute inset-y-0 rounded-full bg-brand-accent"
                    style={{ left: -14, right: -14 }}
                  />
                </View>
              ) : null
            }
            {() =>
              props.options.length > 1
                ? props.options.map((option, index) => {
                    const filled = index < activeIndex();
                    const dotFraction = resolveSteppedSliderFraction(
                      index,
                      props.options.length,
                    );
                    return (
                      <View
                        testID={option.testID}
                        class={`pointer-events-none absolute size-1.5 rounded-full ${filled ? "bg-brand-accent-foreground/50" : "bg-foreground-extra-muted/75"}`}
                        style={{ left: `${dotFraction * 100}%`, marginLeft: -3 }}
                      />
                    );
                  })
                : null
            }
          </View>
        </View>
        <BaseSlider
          testID={props.testID}
          min={0}
          max={Math.max(0, props.options.length - 1)}
          step={1}
          value={activeIndex()}
          disabled={isDisabled()}
          accessibilityLabel={props.accessibilityLabel ?? null}
          accessibilityDescribedBy={describedBy()}
          trackClass="group relative h-9 justify-center px-3.5"
          indicatorClass="h-7 justify-center"
          rangeClass="h-0 bg-transparent"
          thumbClass="z-10 size-6 rounded-full bg-white shadow-sm focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
          thumbStyle={controlTransitionStyle(reduced(), "transform", "fast")}
          onChange={({ value }) => {
            const nextIdx = clampStopIndex(value, props.options.length);
            scrubIndex.set(nextIdx);
            const opt = props.options[nextIdx];
            if (opt) {
              props.onPreviewChange?.(opt.value);
              emitChange(nextIdx);
            }
          }}
          onChangeEnd={({ value }) => {
            const nextIdx = clampStopIndex(value, props.options.length);
            scrubIndex.set(null);
            props.onPreviewChange?.(null);
            emitChange(nextIdx);
          }}
        />
      </View>

      {() => {
        const first = firstOption();
        const last = lastOption();
        if (!first || !last || first.value === last.value) return null;
        return (
          <View class="pointer-events-none flex-row items-center justify-between px-0.5">
            <Text class="truncate text-xs text-muted-foreground">
              {first.label}
            </Text>
            <Text class="truncate text-xs text-muted-foreground">
              {last.label}
            </Text>
          </View>
        );
      }}
    </View>
  );
}
