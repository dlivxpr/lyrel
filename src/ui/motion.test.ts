import { expect, test } from "nsh/test";
import {
  motionDuration,
  motionOffset,
  motionScale,
  motionSpring,
  popupEnterSpec,
  resolveMotionTokens,
} from "./motion";

test("exposes canonical motion token constants", () => {
  expect(motionDuration.instant).toBe(0);
  expect(motionDuration.fast).toBe(120);
  expect(motionDuration.normal).toBe(200);
  expect(motionDuration.slow).toBe(320);
  expect(motionScale.pressed).toBe(0.97);
  expect(motionOffset.popup).toBe(4);
  expect(motionSpring.snappy.stiffness).toBe(400);
  expect(motionSpring.snappy.damping).toBe(40);
  expect(motionSpring.snappy.mass).toBe(1);
});

test("resolves active motion tokens when reduced motion is off", () => {
  const tokens = resolveMotionTokens(false);
  expect(tokens.reduced).toBe(false);
  expect(tokens.duration.instant).toBe(0);
  expect(tokens.duration.fast).toBe(120);
  expect(tokens.duration.normal).toBe(200);
  expect(tokens.duration.slow).toBe(320);
  expect(tokens.scale.pressed).toBe(0.97);
  expect(tokens.offset.popup).toBe(4);
  expect(tokens.spring.snappy).toEqual({ stiffness: 400, damping: 40, mass: 1 });
});

test("resolves opacity-only / instant fallbacks when reduced motion is on", () => {
  const tokens = resolveMotionTokens(true);
  expect(tokens.reduced).toBe(true);
  expect(tokens.duration.instant).toBe(0);
  expect(tokens.duration.fast).toBe(0);
  expect(tokens.duration.normal).toBe(120);
  expect(tokens.duration.slow).toBe(150);
  expect(tokens.scale.pressed).toBe(1);
  expect(tokens.offset.popup).toBe(0);
  expect(tokens.spring.snappy).toBeNull();
});

test("builds popup entrance MotionSpec respecting reduced motion", () => {
  const active = popupEnterSpec(false);
  expect(active.duration).toBe(200);
  expect(active.keyframes).toEqual({
    opacity: [0, 1],
    translateY: [4, 0],
    scale: [0.97, 1],
  });

  const reduced = popupEnterSpec(true);
  expect(reduced.duration).toBe(120);
  expect(reduced.keyframes).toEqual({
    opacity: [0, 1],
  });
});
