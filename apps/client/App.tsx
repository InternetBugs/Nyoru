import { mount } from "nsh";
import { Window } from "nsh/desktop";
import { WorkspaceShell } from "./src/workspace";

mount(() => (
  <Window id="main" title="Nyoru" titleBar={{ style: "hidden", controls: "app" }} restoreBounds
    defaultSize={{ width: 1220, height: 780 }} minSize={{ width: 840, height: 540 }}>
    <WorkspaceShell />
  </Window>
));
