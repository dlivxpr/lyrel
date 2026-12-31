import { expect, test } from "nsh/test";
import {
  projectComposerControlPresentation,
  projectComposerDensity,
  resolveComposerDensity,
  stepComposerDensity,
} from "./composer_density";

test("responsive Composer density follows five width bands", () => {
  expect(resolveComposerDensity(960)).toBe("full");
  expect(resolveComposerDensity(760)).toBe("condensed");
  expect(resolveComposerDensity(600)).toBe("tight");
  expect(resolveComposerDensity(460)).toBe("compact");
  expect(resolveComposerDensity(320)).toBe("iconOnly");
});

test("density hysteresis prevents a resize boundary flip", () => {
  expect(resolveComposerDensity(430, "iconOnly")).toBe("iconOnly");
  expect(resolveComposerDensity(433, "iconOnly")).toBe("compact");
  expect(resolveComposerDensity(848, "condensed")).toBe("condensed");
  expect(resolveComposerDensity(872, "condensed")).toBe("full");
});

test("density projection and stepping preserve the control contract", () => {
  expect(projectComposerDensity("full")).toEqual({
    density: "full",
    showLabels: true,
    showSecondaryLabels: true,
    rowHeight: 36,
    iconSize: "md",
  });
  expect(projectComposerDensity("iconOnly").showLabels).toBe(false);
  expect(stepComposerDensity("tight", "in")).toBe("compact");
  expect(stepComposerDensity("full", "out")).toBe("full");
});

test("control presentation matches Paseo 5-level progressive disclosure", () => {
  expect(projectComposerControlPresentation("full")).toEqual({
    showCarets: true,
    showThinkingLabel: true,
    showModeLabel: true,
    aggregateFeatures: false,
    foldControls: false,
    showModelLabel: true,
  });
  expect(projectComposerControlPresentation("condensed")).toEqual({
    showCarets: false,
    showThinkingLabel: false,
    showModeLabel: true,
    aggregateFeatures: true,
    foldControls: false,
    showModelLabel: true,
  });
  expect(projectComposerControlPresentation("tight")).toEqual({
    showCarets: false,
    showThinkingLabel: false,
    showModeLabel: false,
    aggregateFeatures: true,
    foldControls: false,
    showModelLabel: true,
  });
  expect(projectComposerControlPresentation("compact")).toEqual({
    showCarets: false,
    showThinkingLabel: true,
    showModeLabel: false,
    aggregateFeatures: true,
    foldControls: true,
    showModelLabel: true,
  });
  expect(projectComposerControlPresentation("iconOnly")).toEqual({
    showCarets: false,
    showThinkingLabel: false,
    showModeLabel: false,
    aggregateFeatures: true,
    foldControls: true,
    showModelLabel: false,
  });
});
