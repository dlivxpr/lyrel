import { expect, test } from "nsh/test";
import { projectImportProviders } from "./ImportSessionSheet";

test("projectImportProviders deduplicates and sorts the daemon directory", () => {
  expect(
    projectImportProviders([
      { provider: "zeta", label: "Zeta" },
      { provider: "alpha", label: "Alpha" },
      { provider: "zeta", label: "Duplicate" },
      { provider: "", label: "Ignored" },
    ]),
  ).toEqual([
    { value: "alpha", title: "Alpha" },
    { value: "zeta", title: "Zeta" },
  ]);
});
