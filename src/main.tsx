import React from "react";
import ReactDOM from "react-dom/client";
import { initAppearanceFromCache } from "./theme";
import App from "./App";
import "./styles.css";

// Synchronously apply cached theme, typography, and color-scheme before first paint (zero FOUC, CSP-safe)
initAppearanceFromCache();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
