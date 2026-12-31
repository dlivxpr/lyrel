import { cleanup, mount, signal } from "nsh";
import { Application, isAvailable as desktopAvailable, Window } from "nsh/desktop";
import { RootShell, saveWindowBounds } from "./src/pages/ShellWindow";

mount(() => {
  if (!desktopAvailable) {
    return <RootShell />;
  }
  const mainOpen = signal(true);
  // Register Dock/app `reopen` above `<Window id="main">` so closing the main window on macOS
  // does not dispose the listener before the user clicks the Dock icon (STD-10).
  const stopReopen = Application.on("reopen", () => {
    if (!mainOpen()) {
      mainOpen.set(true);
    }
    Window.get("main")?.focus();
  });
  cleanup(() => {
    stopReopen();
  });
  return (
    <Window
      id="main"
      open={mainOpen()}
      onOpenChange={({ open }) => mainOpen.set(open)}
      title="Lyrel"
      titleBar={{ style: "hidden" }}
      defaultSize={{ width: 1280, height: 800 }}
      minSize={{ width: 390, height: 600 }}
      restoreBounds
      smoothWheel
      onBoundsChange={({ bounds }) =>
        saveWindowBounds({
          x: bounds.origin.x,
          y: bounds.origin.y,
          width: bounds.size.width,
          height: bounds.size.height,
        })
      }
    >
      {RootShell}
    </Window>
  );
});
