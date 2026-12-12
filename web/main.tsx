import { render } from "@solidjs/web";
import { App } from "./App.tsx";
import { highlighters } from "./diff.ts";
import { preferences } from "./settings.ts";
import { startThemes } from "./themes.ts";
import "./styles.css";

// Nothing the page starts with waits at its top level: a file it waited for that imports one of
// its own would wait for it in turn, and the page would stay blank.
void startThemes([preferences.settings.lightTheme, preferences.settings.darkTheme]).then(() => {
  highlighters();
  render(() => <App />, document.getElementById("root")!);
});
