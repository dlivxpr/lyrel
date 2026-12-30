import { expect, test } from "nsh/test";
import {
  addProjectTabForKey,
  draftForHost,
  isSupportedGithubRepositoryInput,
  splitPathForDirectorySuggestions,
} from "./ProjectWorkspaceDialogs";
import { projectInitials } from "../components/ProjectEditSheet";

test("Add Project keyboard shortcuts map to the three stable tabs", () => {
  expect(addProjectTabForKey("1")).toBe("existing");
  expect(addProjectTabForKey("2")).toBe("clone");
  expect(addProjectTabForKey("3")).toBe("new_folder");
  expect(addProjectTabForKey("4")).toBe(null);
});

test("Add Project keeps the draft for each Host", () => {
  const fallback = {
    path: "/fallback",
    cloneRepo: "",
    cloneTarget: "",
    cloneProtocol: "https" as const,
    newFolderParent: "/tmp",
    newFolderName: "demo",
  };
  expect(draftForHost({ remote: { ...fallback, path: "/remote" } }, "remote", fallback).path).toBe("/remote");
  expect(draftForHost({}, "offline", fallback).path).toBe("/fallback");
});

test("Project initials remain readable for empty, single, and multi-word names", () => {
  expect(projectInitials("")).toBe("?");
  expect(projectInitials("Lyrel")).toBe("LY");
  expect(projectInitials("Lyrel Workspace")).toBe("LW");
});

 test("clone repository input accepts GitHub slugs and HTTPS URLs only", () => {
  expect(isSupportedGithubRepositoryInput("owner/repo")).toBe(true);
  expect(isSupportedGithubRepositoryInput("owner/repo.git")).toBe(true);
  expect(isSupportedGithubRepositoryInput("https://github.com/owner/repo.git")).toBe(true);
  expect(isSupportedGithubRepositoryInput("http://github.com/owner/repo")).toBe(false);
  expect(isSupportedGithubRepositoryInput("https://github.com.evil.test/owner/repo")).toBe(false);
  expect(isSupportedGithubRepositoryInput("https://user:secret@github.com/owner/repo")).toBe(false);
  expect(isSupportedGithubRepositoryInput("https://github.com/owner/repo/tree/main")).toBe(false);
  expect(isSupportedGithubRepositoryInput("owner/repo?token=secret")).toBe(false);
});
test("directory suggestions split a path into a safe root and query", () => {
  expect(splitPathForDirectorySuggestions("/work/lyrel")).toEqual({ root: "/work/", query: "lyrel" });
  expect(splitPathForDirectorySuggestions("", "/home/user")).toEqual({ root: "/home/user", query: "" });
});
