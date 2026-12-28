// The page of `persuader-server setup`. It is separate from the interface of the server, which does not run yet.
import { followSystemTheme } from "@uxmichael/glut";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { takeKey } from "./api";
import { SetupApp } from "./SetupApp";
import "@uxmichael/glut/styles.css";
import "@uxmichael/glut/fonts.css";
import "../styles.css";

followSystemTheme();
takeKey();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <SetupApp />
  </StrictMode>,
);
