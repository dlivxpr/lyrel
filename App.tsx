import { mount } from "nsh";
import { isAvailable as desktopAvailable, Window } from "nsh/desktop";
import { RootShell, saveWindowBounds } from "./src/pages/ShellWindow";

mount(() =>
  desktopAvailable ? (
    <Window
      id="main"
      title="Lyrel"
      titleBar={{ style: "hidden" }}
      defaultSize={{ width: 1280, height: 800 }}
      restoreBounds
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
  ) : (
    <RootShell />
  ),
);
