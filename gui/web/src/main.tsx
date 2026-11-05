import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";
import "./lib/prefs";
import { StoreProvider } from "./lib/store";
import { AddonsProvider } from "./lib/addons";
import { App } from "./App";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <StoreProvider>
      <AddonsProvider>
        <App />
      </AddonsProvider>
    </StoreProvider>
  </StrictMode>,
);
