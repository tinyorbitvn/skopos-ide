import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import { bootstrap } from "./app/bootstrap";
import { installDropGuard } from "./app/dropGuard";
import { Toaster, toast } from "./design";
import { platform } from "./platform";
import "@fontsource/manrope/400.css";
import "@fontsource/manrope/500.css";
import "@fontsource/manrope/600.css";
import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/jetbrains-mono/500.css";
import "@fontsource/jetbrains-mono/600.css";
import "./design/global.css";
import { failureMessage } from "./ipc/client";
import "./kinds";

installDropGuard(window);

// The desktop starts at once; the web edition first checks the session (spec 5.15).
platform.start(() => {
  bootstrap().catch((error) => {
    toast.error("Startup problem", failureMessage(error));
  });

  const root = document.getElementById("root");
  if (root) {
    createRoot(root).render(
      <StrictMode>
        <App />
        <Toaster />
      </StrictMode>,
    );
  }
});
