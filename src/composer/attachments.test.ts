import { expect, test } from "nsh/test";
import {
  attachmentIconContract,
  buildSafeImageDataUrl,
  createForkChatHistoryAttachment,
  decodeBase64ToBytes,
  DEFAULT_MAX_IMAGE_BYTES,
  encodeBytesToBase64,
  foldLongPasteToAttachment,
  LONG_PASTE_FOLD_CHAR_THRESHOLD,
  LONG_PASTE_FOLD_LINE_THRESHOLD,
  readLocalUriAttachment,
  registerAttachmentSourceExtension,
  resolveAttachmentSourceExtension,
  shouldFoldLongPaste,
  toDaemonAttachments,
  validateFileAttachment,
  validateImageAttachment,
} from "./attachments";

test("validateImageAttachment accepts safe raster images within size budget", () => {
  const ok = validateImageAttachment({
    name: "screenshot.png",
    mimeType: "image/png",
    sizeBytes: 1024,
  });
  expect(ok.ok).toBe(true);
});

test("validateImageAttachment rejects SVG, non-image MIME, empty files, and oversized images", () => {
  const svg = validateImageAttachment({
    name: "evil.svg",
    mimeType: "image/svg+xml",
    sizeBytes: 512,
  });
  expect(svg.ok).toBe(false);
  if (!svg.ok) expect(svg.code).toBe("invalid_mime");

  const text = validateImageAttachment({
    name: "notes.txt",
    mimeType: "text/plain",
    sizeBytes: 128,
  });
  expect(text.ok).toBe(false);
  if (!text.ok) expect(text.code).toBe("invalid_mime");

  const empty = validateImageAttachment({
    name: "zero.png",
    mimeType: "image/png",
    sizeBytes: 0,
  });
  expect(empty.ok).toBe(false);
  if (!empty.ok) expect(empty.code).toBe("empty_file");

  const huge = validateImageAttachment({
    name: "huge.webp",
    mimeType: "image/webp",
    sizeBytes: DEFAULT_MAX_IMAGE_BYTES + 1,
  });
  expect(huge.ok).toBe(false);
  if (!huge.ok) expect(huge.code).toBe("file_too_large");
});

test("validateFileAttachment checks size bounds cleanly", () => {
  expect(
    validateFileAttachment({
      name: "report.pdf",
      mimeType: "application/pdf",
      sizeBytes: 2048,
    }).ok,
  ).toBe(true);

  const tooBig = validateFileAttachment(
    { name: "big.bin", mimeType: "application/octet-stream", sizeBytes: 100 },
    { maxFileBytes: 50 },
  );
  expect(tooBig.ok).toBe(false);
  if (!tooBig.ok) expect(tooBig.code).toBe("file_too_large");
});

test("long-paste auto-folding triggers on character or line threshold and preserves full text", () => {
  expect(shouldFoldLongPaste("short text")).toBe(false);

  const longChars = "a".repeat(LONG_PASTE_FOLD_CHAR_THRESHOLD + 1);
  expect(shouldFoldLongPaste(longChars)).toBe(true);

  const manyLines = Array.from(
    { length: LONG_PASTE_FOLD_LINE_THRESHOLD + 1 },
    (_, i) => `line ${i + 1}`,
  ).join("\n");
  expect(shouldFoldLongPaste(manyLines)).toBe(true);

  const folded = foldLongPasteToAttachment(manyLines);
  expect(folded.kind).toBe("text_snippet");
  expect(folded.content).toBe(manyLines);
  expect(folded.status).toBe("ready");
  expect(folded.metadata?.lineCount).toBe(LONG_PASTE_FOLD_LINE_THRESHOLD + 1);
});

test("serializable icon contract covers Slice 1 types and reserved Forge/Review/Plugin extension sources", () => {
  const history = createForkChatHistoryAttachment({
    sourceAgentId: "agent_src_1",
    messageCount: 14,
    summary: "Prior auth refactor context",
  });
  const historyContract = attachmentIconContract(history);
  expect(historyContract.kind).toBe("chat_history");
  expect(historyContract.iconName).toBe("git-branch");
  expect(historyContract.label).toContain("14");

  const daemonPayload = toDaemonAttachments([
    {
      id: "att_file",
      kind: "file",
      label: "notes.md",
      mimeType: "text/markdown",
      sizeBytes: 22,
      uploadId: "upl_1",
      storedPath: "/tmp/upl_1",
      status: "uploaded",
    },
    history,
  ]);
  expect(daemonPayload.length).toBe(2);
  expect((daemonPayload[0] as Record<string, unknown>).type).toBe("file");
  expect((daemonPayload[1] as Record<string, unknown>).type).toBe("chat_history");

  // Reserved extension interface for future Forge / Review / Plugin sources.
  registerAttachmentSourceExtension({
    kind: "forge",
    iconName: "external-link",
    displayName: () => "Forge PR",
    serializeForPrompt: (att) => ({ type: "forge_ref", id: att.id, ref: att.label }),
  });
  const ext = resolveAttachmentSourceExtension("forge");
  expect(ext?.iconName).toBe("external-link");
  const forgeContract = attachmentIconContract({
    id: "att_pr_42",
    kind: "forge",
    label: "PR #42",
    sizeBytes: 0,
    status: "ready",
  });
  expect(forgeContract.kind).toBe("forge");
  expect(forgeContract.iconName).toBe("external-link");
});

test("base64 helpers and readLocalUriAttachment decode Explorer paste.uris/drop files safely", async () => {
  const sample = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3]);
  const b64 = encodeBytesToBase64(sample);
  expect(decodeBase64ToBytes(b64)).toEqual(sample);

  expect(buildSafeImageDataUrl("image/png", b64)).toBe(`data:image/png;base64,${b64}`);
  expect(buildSafeImageDataUrl("image/svg+xml", b64)).toBeUndefined();

  const img = await readLocalUriAttachment(
    {
      readLocalFileBytes: async (uri) => {
        expect(uri).toBe("file:///C:/Users/demo/shot.png");
        return { name: "shot.png", mimeType: "image/png", size: sample.length, bytesBase64: b64 };
      },
    },
    "file:///C:/Users/demo/shot.png",
  );
  expect(img.name).toBe("shot.png");
  expect(img.mimeType).toBe("image/png");
  expect(img.bytes).toEqual(sample);
  expect(img.dataUrl).toBe(`data:image/png;base64,${b64}`);

  const doc = await readLocalUriAttachment(
    {
      readLocalFileBytes: async () => ({
        name: "notes.txt",
        mimeType: "text/plain",
        size: 3,
        bytesBase64: encodeBytesToBase64(new Uint8Array([65, 66, 67])),
      }),
    },
    "C:\\demo\\notes.txt",
  );
  expect(doc.name).toBe("notes.txt");
  expect(doc.dataUrl).toBeUndefined();
});
