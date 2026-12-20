import { mount } from "nsh";
import { Window } from "nsh/desktop";
import { WorkspaceShell } from "./src/workspace";
import { trayReady } from "./src/settings";
import { modal } from "./src/session-state";
import { closeCurrentPanel } from "./src/ui";

mount(() => (
  <Window id="main" title="Nyoru" titleBar={{ style: "hidden", controls: "app" }} restoreBounds
    closeOnPress={!trayReady() && !modal()} onClosePress={() => {
      if (modal()) closeCurrentPanel();
      else if (trayReady()) Window.get("main")?.hide();
    }}
    defaultSize={{ width: 1220, height: 780 }} minSize={{ width: 840, height: 540 }}>
    <WorkspaceShell />
  </Window>
));
