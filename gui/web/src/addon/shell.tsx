import { StrictMode, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import "../styles.css";
import "./bridge";

/** Mount an add-on page. */
export function mount(page: ReactNode) {
  document.body.style.background = "transparent";
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <div className="px-8 py-7 max-w-[1180px] mx-auto">{page}</div>
    </StrictMode>,
  );
}
