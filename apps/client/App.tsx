import { mount } from "nsh";
import { Window } from "nsh/desktop";
import { WorkspaceShell } from "./src/workspace";

mount(() => (
  <Window id="main" title="Nyoru" titleBar={{ style: "hidden" }}>
    <WorkspaceShell />
  </Window>
));
