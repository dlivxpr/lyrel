import { expect, test } from "nsh/test";
import {
  projectExternalTargets,
  resolvePreferredExternalTarget,
} from "./external_targets";

const registry = [
  { id: "vscode", label: "VS Code", kind: "editor" as const, platform: "windows" as const, supportsLineColumn: true },
  { id: "explorer", label: "Explorer", kind: "fileManager" as const, platform: "windows" as const, supportsLineColumn: false },
];

test("external target projection keeps registry metadata separate from probed availability", () => {
  const projection = projectExternalTargets(registry, [], "windows", false);
  expect(projection.registry.length).toBe(2);
  expect(projection.available.length).toBe(0);
  expect(projection.editors.length).toBe(0);
  expect(projection.fileManagers.length).toBe(0);
  expect(projection.nativeActionsAvailable).toBe(true);
  expect(projection.probeAvailable).toBe(false);
});

test("preferred target resolves only from honest available targets", () => {
  expect(resolvePreferredExternalTarget("vscode", registry)?.label).toBe("VS Code");
  expect(resolvePreferredExternalTarget("unknown", registry)).toBe(null);
  expect(resolvePreferredExternalTarget("vscode", [])).toBe(null);
});
