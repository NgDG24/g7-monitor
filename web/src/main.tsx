import React from "react";
import { createRoot } from "react-dom/client";
import { ThemeProvider } from "@openuidev/react-ui";
import "@openuidev/react-ui/index.css";
import "@openuidev/react-ui/components.css";
import "@openuidev/react-ui/defaults.css";
import "./styles.css";
import App from "./App";

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");

createRoot(root).render(
  <React.StrictMode>
    <ThemeProvider mode="dark">
      <App />
    </ThemeProvider>
  </React.StrictMode>,
);
