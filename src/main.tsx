import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

// Installs the browser IPC fallback before any module captures `invoke`.
import "./devbridge";
import { App } from "./App";
import "./styles.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing root element");
}

createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
